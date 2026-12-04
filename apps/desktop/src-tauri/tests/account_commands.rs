//! The account commands end to end: a desktop engine on a temporary data
//! directory, the fake IMAP and SMTP servers (TLS, real protocol
//! conversations), and every command called through `dispatch` exactly as the
//! Tauri wrappers call it. No real mail server and no name lookup: accounts use
//! the fakes on 127.0.0.1 through manual settings.
//!
//! Passwords live in a memory store here, except in the Credential Manager test
//! at the end, which writes only under a `WeMailIt-Test-` prefix and checks that
//! removing the account leaves nothing behind.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeSmtp, FakeSmtpOptions};
use wemailit_core::{
    AccountConfig, AccountId, HtmlWorker, MemorySecretStore, OwnerId, Secret, SecretKey,
    SecretKind, SecretStore, ServerEndpoint, TestHooks, TransportSecurity,
};
use wemailit_desktop_lib::commands::accounts::{self, HostChange, HostMove, ServerConfirm};
use wemailit_desktop_lib::commands::error::CommandError;
use wemailit_desktop_lib::commands::limits::{Policy, WindowLimit};
use wemailit_desktop_lib::commands::mail;
use wemailit_desktop_lib::commands::MailHost;
use wemailit_desktop_lib::engine_host::{self, EngineHost, HostSecrets};
use wemailit_desktop_lib::paths;

#[cfg(windows)]
#[path = "support/credential_manager_lock.rs"]
mod credential_manager_lock;

const ADA: &str = "ada@example.com";
const ADA_PASSWORD: &str = "Ada-Mailbox-Secret-1";
const NEW_PASSWORD: &str = "Ada-Mailbox-Secret-2";
/// A mailbox password the outgoing server does not take.
const IMAP_ONLY: &str = "Ada-Reading-Only-3";
/// A separate sending password (only the outgoing server takes it).
const SENDING: &str = "Ada-Sending-Secret-4";
const BOB: &str = "bob@example.com";
const BOB_PASSWORD: &str = "Bob-Mailbox-Secret-5";

fn test_dir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    base.join(format!("{name}-{}-{nanos}-{n}", std::process::id()))
}

struct Fixture {
    imap: FakeImap,
    /// A second incoming server on another port (Server Settings).
    imap2: FakeImap,
    smtp: FakeSmtp,
    hooks: TestHooks,
    mail: MailHost,
    secrets: Arc<dyn SecretStore>,
    host: Option<EngineHost>,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.host.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn fakes() -> (FakeImap, FakeImap, FakeSmtp, TestHooks) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_message("INBOX", "m1@example.net", "Welcome", "Hello.");
    let imap2 = FakeImap::start().await;
    imap2.add_user(ADA, ADA_PASSWORD);
    imap2.add_message("INBOX", "m1@example.net", "Welcome", "Hello.");
    // The outgoing server takes every password the tests save except IMAP_ONLY.
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: [ADA_PASSWORD, NEW_PASSWORD, SENDING]
            .into_iter()
            .map(|p| (ADA.to_owned(), p.to_owned()))
            .chain([(BOB.to_owned(), BOB_PASSWORD.to_owned())])
            .collect(),
        ..FakeSmtpOptions::default()
    })
    .await;
    let hooks = TestHooks::trust_roots(&[
        imap.certificate_der().to_vec(),
        imap2.certificate_der().to_vec(),
        smtp.certificate_der().to_vec(),
    ])
    .unwrap();
    (imap, imap2, smtp, hooks)
}

async fn fixture_with(
    policy: &Policy,
    secrets: HostSecrets,
    store: Arc<dyn SecretStore>,
) -> Fixture {
    let (imap, imap2, smtp, hooks) = fakes().await;
    let dir = test_dir("account-commands");
    let host = engine_host::open_with_hooks(
        paths::prepare(dir.clone()).unwrap(),
        secrets,
        HtmlWorker::InProcess,
        hooks.clone(),
    )
    .unwrap();
    let engine = host.engine().clone();
    Fixture {
        imap,
        imap2,
        smtp,
        hooks,
        mail: MailHost::with_policy(Some(engine), *policy),
        secrets: store,
        host: Some(host),
        dir,
    }
}

async fn fixture() -> Fixture {
    let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    fixture_with(&Policy::desktop(), HostSecrets::Other(store.clone()), store).await
}

fn code(e: &CommandError) -> &'static str {
    e.code.as_str()
}

fn field(e: &CommandError) -> (String, String) {
    let f = &e.fields.as_ref().expect("a field problem")[0];
    (f.field.clone(), f.code.clone())
}

impl Fixture {
    async fn call(&self, name: &str, args: Value) -> Value {
        let result = if name.starts_with("account_") {
            accounts::dispatch(&self.mail, name, args).await
        } else {
            mail::dispatch(&self.mail, name, args).await
        };
        match result {
            Ok(v) => v,
            Err(e) => panic!("{name}: {e:?}"),
        }
    }

    async fn fail(&self, name: &str, args: Value) -> CommandError {
        let result = if name.starts_with("account_") {
            accounts::dispatch(&self.mail, name, args).await
        } else {
            mail::dispatch(&self.mail, name, args).await
        };
        match result {
            Ok(v) => panic!("{name} succeeded: {v}"),
            Err(e) => e,
        }
    }

    /// `account_add` arguments for the fakes (manual settings: IMAP and SMTP
    /// with TLS on their own ports).
    fn add_args(&self, password: &str) -> Value {
        json!({
            "displayName": "Ada Lovelace",
            "email": ADA,
            "password": password,
            "imap": { "host": "127.0.0.1", "port": self.imap.port(), "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": self.smtp.port(), "security": "tls" },
        })
    }

    /// Closes the engine and opens the same data directory again, as a restart
    /// of the app does (same secret store).
    fn reopen(&mut self) {
        self.mail = MailHost::new(None);
        drop(self.host.take());
        let host = engine_host::open_with_hooks(
            paths::prepare(self.dir.clone()).unwrap(),
            HostSecrets::Other(self.secrets.clone()),
            HtmlWorker::InProcess,
            self.hooks.clone(),
        )
        .unwrap();
        self.mail = MailHost::with_policy(Some(host.engine().clone()), Policy::desktop());
        self.host = Some(host);
    }

    fn saved(&self, id: i64, kind: SecretKind) -> Option<String> {
        let key = SecretKey::new(OwnerId::local(), AccountId(id), kind);
        self.secrets
            .get(&key)
            .unwrap()
            .map(|s| s.expose().to_owned())
    }

    async fn list(&self) -> Vec<Value> {
        self.call("account_list", json!({}))
            .await
            .as_array()
            .unwrap()
            .clone()
    }
}

fn num(v: &Value) -> i64 {
    v.as_str().unwrap().parse().unwrap()
}

/// The stand-in for the native confirmation of a new mail server: answers
/// `answer` and keeps every question.
#[derive(Debug)]
struct TestConfirm {
    answer: AtomicBool,
    asked: Mutex<Vec<HostChange>>,
}

impl TestConfirm {
    fn answering(answer: bool) -> Arc<Self> {
        Arc::new(Self {
            answer: AtomicBool::new(answer),
            asked: Mutex::new(Vec::new()),
        })
    }

    /// The answer from now on (the host keeps the first confirmation it is given).
    fn set_answer(&self, answer: bool) {
        self.answer.store(answer, Ordering::SeqCst);
    }

    fn asked(&self) -> Vec<HostChange> {
        self.asked.lock().unwrap().clone()
    }
}

impl ServerConfirm for TestConfirm {
    fn confirm(&self, change: &HostChange) -> bool {
        self.asked.lock().unwrap().push(change.clone());
        self.answer.load(Ordering::SeqCst)
    }
}

/// A memory store that counts deletes and can be told to fail.
#[derive(Debug)]
struct WatchedStore {
    inner: MemorySecretStore,
    deletes: AtomicU32,
    fail_smtp_set: AtomicBool,
    fail_delete_account: AtomicBool,
    smtp_set_failed: AtomicBool,
}

impl WatchedStore {
    fn new() -> Self {
        Self {
            inner: MemorySecretStore::new(),
            deletes: AtomicU32::new(0),
            fail_smtp_set: AtomicBool::new(false),
            fail_delete_account: AtomicBool::new(false),
            smtp_set_failed: AtomicBool::new(false),
        }
    }
}

impl SecretStore for WatchedStore {
    fn get(&self, key: &SecretKey) -> wemailit_core::Result<Option<Secret>> {
        self.inner.get(key)
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> wemailit_core::Result<()> {
        if key.kind() == SecretKind::SmtpPassword && self.fail_smtp_set.load(Ordering::SeqCst) {
            self.smtp_set_failed.store(true, Ordering::SeqCst);
            return Err(wemailit_core::Error::SecretStore("test".into()));
        }
        self.inner.set(key, secret)
    }

    fn delete(&self, key: &SecretKey) -> wemailit_core::Result<()> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete(key)
    }

    /// Fails (when told to) only after a sending password failed to save: the
    /// engine also clears an account's entry before it adds the account.
    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> wemailit_core::Result<()> {
        if self.fail_delete_account.load(Ordering::SeqCst)
            && self.smtp_set_failed.load(Ordering::SeqCst)
        {
            return Err(wemailit_core::Error::SecretStore("test".into()));
        }
        self.inner.delete_account(owner, account)
    }
}

async fn watched_fixture() -> (Fixture, Arc<WatchedStore>) {
    let store = Arc::new(WatchedStore::new());
    let dyn_store: Arc<dyn SecretStore> = store.clone();
    let f = fixture_with(
        &Policy::desktop(),
        HostSecrets::Other(dyn_store.clone()),
        dyn_store,
    )
    .await;
    (f, store)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adding_checks_the_password_first_and_saves_only_then() {
    let f = fixture().await;
    assert_eq!(f.list().await, Vec::<Value>::new());

    // A wrong password: refused under Password, nothing saved.
    let e = f.fail("account_add", f.add_args("wrong")).await;
    assert_eq!((code(&e), e.status), ("mail_authentication_failed", 422));
    assert_eq!(field(&e), ("password".to_owned(), "rejected".to_owned()));
    assert_eq!(f.list().await, Vec::<Value>::new());

    // Nothing listening: the message belongs to the incoming server.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut args = f.add_args(ADA_PASSWORD);
    args["imap"]["port"] = json!(closed);
    let e = f.fail("account_add", args).await;
    assert_eq!(code(&e), "mail_server_unavailable");
    assert_eq!(
        field(&e),
        ("imap.host".to_owned(), "unreachable".to_owned())
    );
    assert_eq!(f.list().await, Vec::<Value>::new());

    // The right one: added, listed as connected, no password anywhere.
    let added = f.call("account_add", f.add_args(ADA_PASSWORD)).await;
    let text = added.to_string();
    assert!(!text.contains(ADA_PASSWORD), "{text}");
    assert_eq!(added["email"], ADA);
    assert_eq!(added["displayName"], "Ada Lovelace");
    assert_eq!(added["kind"], "imap");
    assert_eq!(added["imap"]["port"], json!(f.imap.port()));
    assert_eq!(added["state"]["status"], "connected");
    assert_eq!(added["lastSyncedAt"], Value::Null);
    let list = f.list().await;
    assert_eq!(list.len(), 1);
    assert!(!Value::Array(list.clone())
        .to_string()
        .contains(ADA_PASSWORD));

    // It works: the mail command syncs it.
    let id = num(&list[0]["id"]);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    assert!(f.list().await[0]["lastSyncedAt"].is_i64());

    // The same address again is refused before anything is contacted.
    let logins = f.imap.logins();
    let e = f.fail("account_add", f.add_args(ADA_PASSWORD)).await;
    assert_eq!(field(&e), ("email".to_owned(), "duplicate".to_owned()));
    assert_eq!(f.imap.logins(), logins);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_settings_are_refused_without_contacting_anything() {
    let f = fixture().await;
    let connections = f.imap.connections();
    let mut args = f.add_args(ADA_PASSWORD);
    args["imap"]["host"] = json!("https://mail.example.com/");
    args["email"] = json!("not an address");
    let e = f.fail("account_add", args).await;
    assert_eq!((code(&e), e.status), ("validation_failed", 422));
    let fields: Vec<String> = e.fields.unwrap().into_iter().map(|p| p.field).collect();
    assert_eq!(fields, ["email", "imap.host"]);

    // Plain text, unknown fields, paths: the arguments cannot be read.
    let mut plain = f.add_args(ADA_PASSWORD);
    plain["imap"]["security"] = json!("none");
    assert_eq!(code(&f.fail("account_add", plain).await), "invalid_body");
    let mut extra = f.add_args(ADA_PASSWORD);
    extra["dataDir"] = json!("C:\\Windows");
    assert_eq!(code(&f.fail("account_add", extra).await), "invalid_body");
    let e = f.fail("account_detect", json!({ "email": "nobody" })).await;
    assert_eq!(field(&e), ("email".to_owned(), "invalid".to_owned()));
    // Oversized arguments.
    let mut big = f.add_args(ADA_PASSWORD);
    big["password"] = json!("x".repeat(20_000));
    assert_eq!(code(&f.fail("account_add", big).await), "payload_too_large");
    assert_eq!(f.imap.connections(), connections);
    assert_eq!(code(&f.fail("account_drop", json!({})).await), "not_found");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_can_be_stopped_and_then_saves_nothing() {
    let f = fixture().await;
    let (reached, release) = f.imap.hold("AUTHENTICATE");
    let mail = f.mail.clone();
    let args = f.add_args(ADA_PASSWORD);
    let adding = tokio::spawn(async move { accounts::dispatch(&mail, "account_add", args).await });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the login arrived");
    // A second check waits for none: one at a time.
    let e = f.fail("account_add", f.add_args(ADA_PASSWORD)).await;
    assert_eq!(code(&e), "mail_busy");
    assert_eq!(f.call("account_add_cancel", json!({})).await, Value::Null);
    let e = adding.await.unwrap().unwrap_err();
    assert_eq!((code(&e), e.status), ("conflict", 409));
    release.notify_one();
    assert_eq!(f.list().await, Vec::<Value>::new());
    // Stopping when nothing runs does nothing.
    assert_eq!(f.call("account_add_cancel", json!({})).await, Value::Null);
    f.call("account_add", f.add_args(ADA_PASSWORD)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_the_password_checks_it_first() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    // The password changes on the mail server: syncing now needs the new one.
    f.imap.remove_user(ADA);
    f.imap.add_user(ADA, NEW_PASSWORD);
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    assert_eq!(f.list().await[0]["state"]["status"], "password_needed");
    // A clear refusal removes the saved password, so it is not tried again.
    assert_eq!(f.saved(id, SecretKind::ImapPassword), None);
    let offered = f.imap.passwords_offered().len();
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    assert_eq!(
        f.imap.passwords_offered().len(),
        offered,
        "nothing was tried"
    );

    let e = f
        .fail(
            "account_change_password",
            json!({ "accountId": id, "password": "still-wrong" }),
        )
        .await;
    assert_eq!(field(&e), ("password".to_owned(), "rejected".to_owned()));
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword),
        None,
        "a refused password is not saved"
    );

    let changed = f
        .call(
            "account_change_password",
            json!({ "accountId": id, "password": NEW_PASSWORD, "smtpPassword": SENDING }),
        )
        .await;
    assert!(!changed.to_string().contains(NEW_PASSWORD));
    assert_eq!(changed["state"]["status"], "connected");
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(NEW_PASSWORD)
    );
    assert_eq!(
        f.saved(id, SecretKind::SmtpPassword).as_deref(),
        Some(SENDING)
    );
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");

    // Without a sending password the separate one is removed.
    f.call(
        "account_change_password",
        json!({ "accountId": id, "password": NEW_PASSWORD }),
    )
    .await;
    assert_eq!(f.saved(id, SecretKind::SmtpPassword), None);
    // Nothing was ever sent by the checks.
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");

    // Unknown and malformed ids are not found.
    for bad in [0, -1, 999] {
        let e = f
            .fail(
                "account_change_password",
                json!({ "accountId": bad, "password": NEW_PASSWORD }),
            )
            .await;
        assert_eq!(code(&e), "not_found");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sending_password_is_checked_without_sending() {
    let f = fixture().await;
    // The incoming server takes a password the outgoing server refuses.
    f.imap.remove_user(ADA);
    f.imap.add_user(ADA, IMAP_ONLY);
    let e = f.fail("account_add", f.add_args(IMAP_ONLY)).await;
    assert_eq!((code(&e), e.status), ("mail_authentication_failed", 422));
    assert_eq!(
        field(&e),
        ("smtpPassword".to_owned(), "rejected".to_owned())
    );
    assert!(e.message.starts_with("Reading mail works"), "{}", e.message);
    assert!(!format!("{e:?}").contains(IMAP_ONLY));
    assert_eq!(f.list().await, Vec::<Value>::new());

    // A wrong Outgoing Password: refused on its own field.
    let mut args = f.add_args(IMAP_ONLY);
    args["smtpPassword"] = json!("also-wrong");
    let e = f.fail("account_add", args).await;
    assert_eq!(
        field(&e),
        ("smtpPassword".to_owned(), "rejected".to_owned())
    );
    assert_eq!(
        e.message,
        "The outgoing server (SMTP) did not accept this password."
    );
    assert_eq!(f.list().await, Vec::<Value>::new());

    // The right one: both saved, each under its own kind.
    let mut args = f.add_args(IMAP_ONLY);
    args["smtpPassword"] = json!(SENDING);
    let added = f.call("account_add", args).await;
    assert!(!added.to_string().contains(SENDING));
    let id = num(&added["id"]);
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(IMAP_ONLY)
    );
    assert_eq!(
        f.saved(id, SecretKind::SmtpPassword).as_deref(),
        Some(SENDING)
    );

    // Change Password without the separate one: the outgoing server refuses
    // the mailbox password, nothing changes.
    let e = f
        .fail(
            "account_change_password",
            json!({ "accountId": id, "password": IMAP_ONLY }),
        )
        .await;
    assert_eq!(
        field(&e),
        ("smtpPassword".to_owned(), "rejected".to_owned())
    );
    assert!(e.message.contains("Enter the password for sending below"));
    assert_eq!(
        f.saved(id, SecretKind::SmtpPassword).as_deref(),
        Some(SENDING)
    );

    // Signed in, never sent anything.
    assert!(f.smtp.logins() >= 1);
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_refusal_keeps_the_password() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.imap
        .set_login_reply(Some("NO [UNAVAILABLE] Try again later"));
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_ne!(code(&e), "mail_authentication_failed");
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );
    // "Try later" says nothing about the account: the status stays.
    assert_eq!(f.list().await[0]["state"]["status"], "connected");
    f.imap.set_login_reply(None);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_status_survives_a_restart() {
    let mut f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.imap.remove_user(ADA);
    f.imap.add_user(ADA, NEW_PASSWORD);
    f.fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    let before = f.list().await[0]["state"].clone();
    assert_eq!(before["status"], "password_needed");
    f.reopen();
    let after = f.list().await;
    assert_eq!(after[0]["state"], before);
    assert_eq!(f.saved(id, SecretKind::ImapPassword), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_settings_are_checked_with_the_saved_passwords_first() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call("mail_sync_account", json!({ "accountId": id }))
        .await;
    let folders = f.call("mail_folders", json!({ "accountId": id })).await;
    let servers = |imap_port: u16, smtp_port: u16| {
        json!({
            "accountId": id,
            "imap": { "host": "127.0.0.1", "port": imap_port, "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": smtp_port, "security": "tls" },
        })
    };
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };

    // Invalid settings and unknown ids: nothing is contacted.
    let connections = (f.imap2.connections(), f.smtp.connections());
    let mut bad = servers(f.imap2.port(), f.smtp.port());
    bad["imap"]["host"] = json!("https://mail.example.com/");
    bad["smtp"]["port"] = json!(0);
    let e = f.fail("account_update_servers", bad).await;
    let fields: Vec<String> = e.fields.unwrap().into_iter().map(|p| p.field).collect();
    assert_eq!(fields, ["imap.host", "smtp.port"]);
    let mut extra = servers(f.imap2.port(), f.smtp.port());
    extra["password"] = json!("x");
    assert_eq!(
        code(&f.fail("account_update_servers", extra).await),
        "invalid_body"
    );
    for bad in [0, -1, 999] {
        let mut args = servers(f.imap2.port(), f.smtp.port());
        args["accountId"] = json!(bad);
        assert_eq!(
            code(&f.fail("account_update_servers", args).await),
            "not_found"
        );
    }
    assert_eq!((f.imap2.connections(), f.smtp.connections()), connections);

    // The outgoing server cannot be reached: nothing changes.
    let e = f
        .fail("account_update_servers", servers(f.imap2.port(), closed))
        .await;
    assert_eq!(field(&e).0, "smtp.host");
    assert_eq!(f.list().await[0]["imap"]["port"], json!(f.imap.port()));

    // The new incoming server refuses the saved password: reported, nothing
    // changes, and the saved password is kept.
    f.imap2.remove_user(ADA);
    f.imap2.add_user(ADA, NEW_PASSWORD);
    let e = f
        .fail(
            "account_update_servers",
            servers(f.imap2.port(), f.smtp.port()),
        )
        .await;
    assert_eq!(
        field(&e),
        ("password".to_owned(), "saved_rejected".to_owned())
    );
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );
    assert_eq!(f.list().await[0]["imap"]["port"], json!(f.imap.port()));

    // Another port on the same host: saved, the downloaded mail kept.
    f.imap2.remove_user(ADA);
    f.imap2.add_user(ADA, ADA_PASSWORD);
    let saved = f
        .call(
            "account_update_servers",
            servers(f.imap2.port(), f.smtp.port()),
        )
        .await;
    assert_eq!(saved["mailRemoved"], false);
    assert_eq!(saved["account"]["imap"]["port"], json!(f.imap2.port()));
    assert_eq!(saved["account"]["state"]["status"], "connected");
    assert!(!saved.to_string().contains(ADA_PASSWORD));
    assert_eq!(
        f.call("mail_folders", json!({ "accountId": id })).await,
        folders
    );
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_deletes_the_account_its_passwords_and_its_mail() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(
        f.call("account_remove", json!({ "accountId": id })).await,
        Value::Null
    );
    assert_eq!(f.list().await, Vec::<Value>::new());
    let key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::ImapPassword);
    assert!(f.secrets.get(&key).unwrap().is_none());
    let e = f.fail("mail_folders", json!({ "accountId": id })).await;
    assert_eq!(code(&e), "not_found");
    let e = f.fail("account_remove", json!({ "accountId": id })).await;
    assert_eq!(code(&e), "not_found");
    // Nothing on the mail server changed.
    assert_eq!(f.imap.uids("INBOX").len(), 1);
    // Added again, it starts without a status from before.
    let again = f.call("account_add", f.add_args(ADA_PASSWORD)).await;
    assert_eq!(again["lastSyncedAt"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checks_are_rate_limited() {
    let policy = Policy {
        checks: WindowLimit {
            max: 2,
            window: Duration::from_secs(60),
        },
        ..Policy::desktop()
    };
    let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let f = fixture_with(&policy, HostSecrets::Other(store.clone()), store).await;
    for _ in 0..2 {
        f.fail("account_add", f.add_args("wrong")).await;
    }
    let logins = f.imap.passwords_offered().len();
    let e = f.fail("account_add", f.add_args(ADA_PASSWORD)).await;
    assert_eq!((code(&e), e.status), ("rate_limited", 429));
    assert!(e.retry_after_seconds.unwrap() > 0);
    let e = f
        .fail(
            "account_change_password",
            json!({ "accountId": 1, "password": "x" }),
        )
        .await;
    assert_eq!(code(&e), "rate_limited");
    let e = f
        .fail(
            "account_update_servers",
            json!({
                "accountId": 1,
                "imap": { "host": "127.0.0.1", "port": f.imap.port(), "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": f.smtp.port(), "security": "tls" },
            }),
        )
        .await;
    assert_eq!(code(&e), "rate_limited");
    // Removing counts like the other account commands.
    let e = f.fail("account_remove", json!({ "accountId": 1 })).await;
    assert_eq!(code(&e), "rate_limited");
    assert_eq!(
        f.imap.passwords_offered().len(),
        logins,
        "nothing was tried"
    );
    assert_eq!(f.smtp.connections(), 0);
}

#[tokio::test]
async fn without_an_engine_the_commands_fail_with_internal() {
    let host = MailHost::new(None);
    let e = accounts::dispatch(&host, "account_list", json!({}))
        .await
        .unwrap_err();
    assert_eq!((code(&e), e.status), ("internal", 500));
}

/// Server Settings arguments for the fakes.
fn servers(id: i64, imap_host: &str, imap_port: u16, smtp_host: &str, smtp_port: u16) -> Value {
    json!({
        "accountId": id,
        "imap": { "host": imap_host, "port": imap_port, "security": "tls" },
        "smtp": { "host": smtp_host, "port": smtp_port, "security": "tls" },
    })
}

/// F3: a new IMAP or SMTP host is confirmed outside the window before the
/// saved passwords go anywhere; declining contacts nothing and changes nothing;
/// a new port on the same hosts asks nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_host_is_confirmed_first_and_declining_changes_nothing() {
    let f = fixture().await;
    let confirm = TestConfirm::answering(false);
    f.mail.set_server_confirm(confirm.clone());
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call("mail_sync_account", json!({ "accountId": id }))
        .await;
    let folders = f.call("mail_folders", json!({ "accountId": id })).await;

    // Another port on the same hosts: nothing is asked, it is saved.
    let saved = f
        .call(
            "account_update_servers",
            servers(id, "127.0.0.1", f.imap2.port(), "127.0.0.1.", f.smtp.port()),
        )
        .await;
    assert_eq!(saved["mailRemoved"], false);
    assert!(confirm.asked().is_empty(), "{:?}", confirm.asked());

    // A new IMAP host: asked, declined, nothing contacted or changed.
    let contacted = || {
        (
            f.imap.connections(),
            f.imap2.connections(),
            f.smtp.connections(),
        )
    };
    let before = contacted();
    let e = f
        .fail(
            "account_update_servers",
            servers(id, "localhost", f.imap2.port(), "127.0.0.1", f.smtp.port()),
        )
        .await;
    assert_eq!((code(&e), e.status), ("conflict", 409));
    assert!(e.fields.is_none(), "{e:?}");
    assert_eq!(contacted(), before, "nothing was contacted");
    let asked = confirm.asked();
    assert_eq!(
        asked,
        [HostChange {
            email: ADA.to_owned(),
            imap: Some(HostMove {
                from: "127.0.0.1".to_owned(),
                to: "localhost".to_owned(),
            }),
            smtp: None,
            filters: None,
        }]
    );
    let text = asked[0].text();
    assert!(
        text.contains(ADA)
            && text
                .contains("Incoming server, saved:\n127.0.0.1\nIncoming server, new:\nlocalhost"),
        "{text}"
    );
    assert!(text.contains("password saved for this account"), "{text}");
    assert_eq!(asked[0].title(), "Sign In To A New Mail Server?");

    // A new SMTP host only: asked too.
    let e = f
        .fail(
            "account_update_servers",
            servers(id, "127.0.0.1", f.imap2.port(), "localhost", f.smtp.port()),
        )
        .await;
    assert_eq!(code(&e), "conflict");
    assert_eq!(confirm.asked()[1].imap, None);
    assert_eq!(
        confirm.asked()[1].smtp.as_ref().map(|m| m.to.as_str()),
        Some("localhost")
    );
    assert_eq!(contacted(), before, "nothing was contacted");

    // Nothing changed: the servers, the mail, the password, the status.
    let account = &f.list().await[0];
    assert_eq!(account["imap"]["host"], "127.0.0.1");
    assert_eq!(account["imap"]["port"], json!(f.imap2.port()));
    assert_eq!(account["smtp"]["host"], "127.0.0.1");
    assert_eq!(account["state"]["status"], "connected");
    assert_eq!(
        f.call("mail_folders", json!({ "accountId": id })).await,
        folders
    );
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );

    // Without a confirmation in place a new host is refused, unasked.
    let bare = MailHost::with_policy(
        Some(f.host.as_ref().unwrap().engine().clone()),
        Policy::desktop(),
    );
    let e = accounts::dispatch(
        &bare,
        "account_update_servers",
        servers(id, "localhost", f.imap2.port(), "127.0.0.1", f.smtp.port()),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&e), "internal");
    assert_eq!(contacted(), before, "nothing was contacted");
}

/// `account_set_filter_server` arguments are checked like a mail server the
/// person enters, before anything else.
async fn filter_server_arguments_are_checked(f: &Fixture, id: i64) {
    for (server, want) in [
        (json!({ "host": "", "port": 4190 }), "server.host"),
        (
            json!({ "host": "sieve.example.net", "port": 0 }),
            "server.port",
        ),
        (
            json!({ "host": "https://sieve.example.net/", "port": 4190 }),
            "server.host",
        ),
    ] {
        let e = f
            .fail(
                "account_set_filter_server",
                json!({ "accountId": id, "server": server }),
            )
            .await;
        assert_eq!(field(&e).0, want, "{e:?}");
    }
    let e = f
        .fail(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "localhost", "port": 4190, "x": 1 } }),
        )
        .await;
    assert_eq!(code(&e), "invalid_body");
    let e = f
        .fail(
            "account_set_filter_server",
            json!({ "accountId": id + 100, "server": null }),
        )
        .await;
    assert_eq!(code(&e), "not_found");
}

/// Server Settings → Filters (ManageSieve): a new filter host is confirmed
/// first (the saved password will be sent there) and declining changes
/// nothing; another port on the same host is not asked; nothing is
/// contacted; the saved password and the mail are kept; `null` goes back to
/// the default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_filter_host_is_confirmed_first_and_nothing_is_contacted() {
    let f = fixture().await;
    let confirm = TestConfirm::answering(false);
    f.mail.set_server_confirm(confirm.clone());
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    assert_eq!(f.list().await[0]["filterServer"], Value::Null);
    let contacted = || (f.imap.connections(), f.smtp.connections());
    let before = contacted();

    filter_server_arguments_are_checked(&f, id).await;
    assert_eq!(confirm.asked().len(), 0);

    // Another port on the IMAP host: not asked, saved.
    let saved = f
        .call(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "127.0.0.1", "port": 4191 } }),
        )
        .await;
    assert_eq!(
        saved["filterServer"],
        json!({ "host": "127.0.0.1", "port": 4191 })
    );
    assert_eq!(confirm.asked().len(), 0, "{:?}", confirm.asked());

    // A new host: asked, declined, nothing changed.
    let e = f
        .fail(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "localhost", "port": 4190 } }),
        )
        .await;
    assert_eq!((code(&e), e.status), ("conflict", 409));
    let asked = confirm.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].imap, None);
    assert_eq!(asked[0].smtp, None);
    assert_eq!(
        asked[0].filters,
        Some(HostMove {
            from: "127.0.0.1".to_owned(),
            to: "localhost".to_owned(),
        })
    );
    assert!(asked[0].text().contains("localhost"), "{}", asked[0].text());
    assert_eq!(
        f.list().await[0]["filterServer"],
        json!({ "host": "127.0.0.1", "port": 4191 })
    );

    // Agreed: saved; the password and the account's servers are kept.
    confirm.set_answer(true);
    let saved = f
        .call(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "localhost", "port": 4190 } }),
        )
        .await;
    assert_eq!(
        saved["filterServer"],
        json!({ "host": "localhost", "port": 4190 })
    );
    assert_eq!(saved["imap"]["host"], "127.0.0.1");
    assert_eq!(confirm.asked().len(), 2);
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );

    // Back to the default (the IMAP host on 4190): asked, as a new host.
    let saved = f
        .call(
            "account_set_filter_server",
            json!({ "accountId": id, "server": null }),
        )
        .await;
    assert_eq!(saved["filterServer"], Value::Null);
    assert_eq!(confirm.asked().len(), 3);
    assert_eq!(contacted(), before, "nothing was contacted");
}

/// A new host longer than the confirmation shows whole is a field problem:
/// no dialog, nothing contacted, nothing changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_host_too_long_for_the_confirmation_is_a_field_problem() {
    let f = fixture().await;
    let confirm = TestConfirm::answering(true);
    f.mail.set_server_confirm(confirm.clone());
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    let before = (f.imap.connections(), f.smtp.connections());
    // A valid host name (labels of at most 63), 128 characters long.
    let long = format!("{}.{}.example", "a".repeat(60), "b".repeat(58));
    assert!(long.len() > accounts::MAX_CONFIRMED_HOST_CHARS);
    let e = f
        .fail(
            "account_update_servers",
            servers(id, "127.0.0.1", f.imap.port(), &long, f.smtp.port()),
        )
        .await;
    assert_eq!((code(&e), e.status), ("validation_failed", 422));
    let fields = e.fields.clone().unwrap();
    assert_eq!(
        (fields[0].field.as_str(), fields[0].code.as_str()),
        ("smtp.host", "too_long")
    );
    assert!(confirm.asked().is_empty(), "{:?}", confirm.asked());
    assert_eq!((f.imap.connections(), f.smtp.connections()), before);
    assert_eq!(f.list().await[0]["smtp"]["host"], "127.0.0.1");
}

/// Server Settings with two accounts: a new incoming host removes the mail of
/// the changed account only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_settings_with_two_accounts_removes_only_the_changed_accounts_mail() {
    let f = fixture().await;
    let confirm = TestConfirm::answering(true);
    f.mail.set_server_confirm(confirm.clone());
    f.imap.add_user(BOB, BOB_PASSWORD);
    let ada = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    let mut bob_args = f.add_args(BOB_PASSWORD);
    bob_args["email"] = json!(BOB);
    bob_args["displayName"] = json!("Bob");
    let bob = num(&f.call("account_add", bob_args).await["id"]);
    for id in [ada, bob] {
        let sync = f
            .call("mail_sync_account", json!({ "accountId": id }))
            .await;
        assert_eq!(sync["status"], "completed");
    }
    let ada_before = f.call("mail_folders", json!({ "accountId": ada })).await;
    let bob_before = f.call("mail_folders", json!({ "accountId": bob })).await;
    assert!(ada_before
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["lastSyncedAt"].is_i64()));

    // Ada's incoming server gets a new name (the same fake, reached as
    // `localhost`): confirmed, checked, saved, her mail removed.
    let saved = f
        .call(
            "account_update_servers",
            servers(ada, "localhost", f.imap.port(), "127.0.0.1", f.smtp.port()),
        )
        .await;
    assert_eq!(saved["mailRemoved"], true);
    assert_eq!(saved["account"]["imap"]["host"], "localhost");
    assert_eq!(confirm.asked().len(), 1);

    // Bob's folders and mail are exactly as they were.
    assert_eq!(
        f.call("mail_folders", json!({ "accountId": bob })).await,
        bob_before
    );
    let bob_list = &f.list().await[1];
    assert_eq!(bob_list["imap"]["host"], "127.0.0.1");
    // Ada's are the new server's folder list, not synced yet.
    let ada_after = f.call("mail_folders", json!({ "accountId": ada })).await;
    assert_ne!(ada_after, ada_before);
    assert!(ada_after
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["lastSyncedAt"].is_null()));
    let sync = f
        .call("mail_sync_account", json!({ "accountId": ada }))
        .await;
    assert_eq!(sync["status"], "completed");
}

/// F5: only `NO [AUTHENTICATIONFAILED]` removes the saved password. A bare
/// `NO`, `NO [ALERT]` and a missing password record Password Needed and remove
/// nothing (no delete is even attempted).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_plain_credentials_refusal_removes_the_saved_password() {
    let (f, store) = watched_fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    for reply in ["NO Login failed.", "NO [ALERT] Your mailbox is locked."] {
        f.imap.set_login_reply(Some(reply));
        let e = f
            .fail("mail_sync_account", json!({ "accountId": id }))
            .await;
        assert_eq!(code(&e), "mail_authentication_failed", "{reply}");
        assert_eq!(f.list().await[0]["state"]["status"], "password_needed");
        assert_eq!(
            f.saved(id, SecretKind::ImapPassword).as_deref(),
            Some(ADA_PASSWORD),
            "{reply}"
        );
    }
    f.imap.set_login_reply(None);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);

    // No saved password: Password Needed, and no removal is called.
    let key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::ImapPassword);
    store.inner.delete(&key).unwrap();
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    assert_eq!(f.list().await[0]["state"]["status"], "password_needed");
    assert_eq!(
        store.deletes.load(Ordering::SeqCst),
        0,
        "no delete attempted"
    );

    // `NO [AUTHENTICATIONFAILED]` (the fake's answer to a wrong password):
    // removed.
    store.inner.set(&key, Secret::from(ADA_PASSWORD)).unwrap();
    f.imap.add_user(ADA, NEW_PASSWORD);
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    assert_eq!(f.saved(id, SecretKind::ImapPassword), None);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 1);
}

/// F6: a sync that started before a password change (it waits for the mail
/// server's answer to the old password while the new one is saved) removes
/// nothing and records nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_that_started_before_a_password_change_removes_and_records_nothing() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    // The password changes on the mail server.
    f.imap.add_user(ADA, NEW_PASSWORD);
    let (reached, release) = f.imap.hold("AUTHENTICATE");
    let mail = f.mail.clone();
    let syncing = tokio::spawn(async move {
        mail::dispatch(&mail, "mail_sync_account", json!({ "accountId": id })).await
    });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the sync's login arrived");
    // The new password is saved while that sync waits for its answer.
    let changed = f
        .call(
            "account_change_password",
            json!({ "accountId": id, "password": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(changed["state"]["status"], "connected");
    let at = changed["state"]["at"].clone();
    release.notify_one();
    let e = syncing.await.unwrap().unwrap_err();
    assert_eq!(code(&e), "mail_authentication_failed");
    // The old password's refusal removed nothing and recorded nothing.
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(NEW_PASSWORD)
    );
    let state = &f.list().await[0]["state"];
    assert_eq!(state["status"], "connected");
    assert_eq!(state["at"], at);
}

/// F6: a sync asked for while a Server Settings check runs waits for it and
/// then counts against the new servers: the old server's refusal of the saved
/// password (which it no longer takes) neither removes it nor records
/// Password Needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_during_a_server_check_removes_and_records_nothing() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call("mail_sync_account", json!({ "accountId": id }))
        .await;
    // The old server stops taking the saved password; the new one (same host,
    // another port) still takes it.
    f.imap.add_user(ADA, NEW_PASSWORD);
    let (reached, release) = f.imap2.hold("LIST");
    let mail = f.mail.clone();
    let args = servers(id, "127.0.0.1", f.imap2.port(), "127.0.0.1", f.smtp.port());
    let updating =
        tokio::spawn(
            async move { accounts::dispatch(&mail, "account_update_servers", args).await },
        );
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the check reached the new server");
    let mail = f.mail.clone();
    let syncing = tokio::spawn(async move {
        mail::dispatch(&mail, "mail_sync_account", json!({ "accountId": id })).await
    });
    // Time for a sync that did not wait to reach the old server.
    tokio::time::sleep(Duration::from_millis(500)).await;
    release.notify_one();
    let saved = updating.await.unwrap().unwrap();
    assert_eq!(saved["account"]["imap"]["port"], json!(f.imap2.port()));
    let _ = syncing.await.unwrap();
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );
    assert_eq!(f.list().await[0]["state"]["status"], "connected");
}

/// F7: when the sending password cannot be saved and removing the half-added
/// account fails too, the error says the account may still be listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_rollback_of_account_add_is_reported() {
    let (f, store) = watched_fixture().await;
    store.fail_smtp_set.store(true, Ordering::SeqCst);
    store.fail_delete_account.store(true, Ordering::SeqCst);
    let mut args = f.add_args(ADA_PASSWORD);
    args["smtpPassword"] = json!(SENDING);
    let e = f.fail("account_add", args.clone()).await;
    assert_eq!((code(&e), e.status), ("internal", 500));
    assert!(e.message.contains("may still be listed"), "{}", e.message);
    assert!(!format!("{e:?}").contains(SENDING));
    assert_eq!(f.list().await.len(), 1, "the account is still listed");

    // Once removing works, a failed sending password leaves nothing behind.
    store.fail_delete_account.store(false, Ordering::SeqCst);
    let id = num(&f.list().await[0]["id"]);
    f.call("account_remove", json!({ "accountId": id })).await;
    let e = f.fail("account_add", args).await;
    assert_eq!(code(&e), "internal");
    assert!(!e.message.contains("may still be listed"), "{}", e.message);
    assert_eq!(f.list().await, Vec::<Value>::new());
}

/// An account with no recorded status (as one created before migration 7, or
/// added outside these commands) lists `state: null`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_without_a_recorded_status_lists_state_null() {
    let f = fixture().await;
    let mut config = AccountConfig::mailcow("Ada", ADA, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", f.imap.port(), TransportSecurity::Tls);
    config.smtp = ServerEndpoint::new("127.0.0.1", f.smtp.port(), TransportSecurity::Tls);
    f.host
        .as_ref()
        .unwrap()
        .engine()
        .for_owner(OwnerId::local())
        .add_account(config, Secret::from(ADA_PASSWORD))
        .await
        .unwrap();
    let list = f.list().await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["state"], Value::Null);
    assert!(list[0].as_object().unwrap().contains_key("state"));
}

/// Removing an account through the command leaves nothing in Windows
/// Credential Manager (only `WeMailIt-Test-` targets are written).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_leaves_nothing_in_credential_manager() {
    use wemailit_desktop_lib::secrets::CredentialManagerStore;

    // Held to the end: no other test process on this machine uses Credential
    // Manager meanwhile (see the module).
    let _machine = credential_manager_lock::credential_manager_lock();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let prefix = format!("WeMailIt-Test-{}-{nanos}", std::process::id());
    let store = Arc::new(CredentialManagerStore::with_prefix(prefix));
    let dyn_store: Arc<dyn SecretStore> = store.clone();
    let f = fixture_with(
        &Policy::desktop(),
        HostSecrets::CredentialManager(store.clone()),
        dyn_store,
    )
    .await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call(
        "account_change_password",
        json!({ "accountId": id, "password": ADA_PASSWORD, "smtpPassword": SENDING }),
    )
    .await;
    let key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::ImapPassword);
    assert!(f.secrets.get(&key).unwrap().is_some());
    f.call("account_remove", json!({ "accountId": id })).await;
    assert!(f.secrets.get(&key).unwrap().is_none());
    let smtp_key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::SmtpPassword);
    assert!(f.secrets.get(&smtp_key).unwrap().is_none());
}

// ---------------------------------------------------------------------------
// Background sync
// ---------------------------------------------------------------------------

/// How long a background sync test waits for something to happen by itself.
const DEADLINE: Duration = Duration::from_secs(60);

/// Background sync every second, an account's first sync at once.
fn fast_background() -> wemailit_core::background::BackgroundSyncConfig {
    let mut config = wemailit_core::background::BackgroundSyncConfig::every(Duration::from_secs(1));
    config.first_delay = Duration::ZERO;
    config.first_spread = Duration::ZERO;
    config.busy_retry = Duration::from_secs(1);
    config.refresh = Duration::from_secs(1);
    config
}

/// One background sync of each account at once, then none for an hour (also
/// after a busy or failed one): for looking at one background sync.
fn one_background() -> wemailit_core::background::BackgroundSyncConfig {
    let hour = Duration::from_hours(1);
    let mut config = wemailit_core::background::BackgroundSyncConfig::every(hour);
    config.first_delay = Duration::ZERO;
    config.first_spread = Duration::ZERO;
    config.busy_retry = hour;
    config
}

/// Polls `done` until it holds, failing after [`DEADLINE`].
async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed() < DEADLINE, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl Fixture {
    /// The subjects in the INBOX of account `id`, read without syncing.
    async fn inbox_subjects(&self, id: i64) -> Vec<String> {
        let folders = self.call("mail_folders", json!({ "accountId": id })).await;
        let Some(inbox) = folders
            .as_array()
            .and_then(|f| f.iter().find(|f| f["role"] == "inbox"))
            .map(|f| num(&f["id"]))
        else {
            return Vec::new();
        };
        let page = self
            .call("mail_conversations", json!({ "folderId": inbox }))
            .await;
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["subject"].as_str().map(str::to_owned))
            .collect()
    }

    /// Waits (polling, up to [`DEADLINE`]) until `subject` is in the INBOX.
    async fn wait_for_subject(&self, id: i64, subject: &str) {
        let started = std::time::Instant::now();
        while !self.inbox_subjects(id).await.iter().any(|s| s == subject) {
            assert!(
                started.elapsed() < DEADLINE,
                "{subject:?} did not arrive by itself"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Waits until the account's recorded status is `status`.
    async fn wait_for_status(&self, status: &str) {
        let started = std::time::Instant::now();
        while self.list().await[0]["state"]["status"] != status {
            assert!(started.elapsed() < DEADLINE, "never {status}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// New mail arrives without pressing Sync; Sync pressed while a background
/// sync of the account runs joins it, and works once it is done; a refused
/// password records Password Needed and is not tried again until it is
/// changed, but only a Sync pressed removes it; stopping ends it all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_sync_brings_new_mail_and_waits_for_a_new_password() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.mail
        .start_background_sync(fast_background(), &tokio::runtime::Handle::current());
    assert!(f.mail.background_sync_running());

    // The first sync and a new message come by themselves.
    f.wait_for_subject(id, "Welcome").await;
    f.imap
        .add_message("INBOX", "m2@example.net", "Fresh News", "Just in.");
    f.wait_for_subject(id, "Fresh News").await;
    assert_eq!(f.list().await[0]["state"]["status"], "connected");
    f.mail.stop_background_sync().await;

    // Sync pressed while a background sync of the account runs: it joins it,
    // waits for it and answers with its result, without a sync of its own.
    let (reached, release) = f.imap.hold("LIST");
    f.mail
        .start_background_sync(one_background(), &tokio::runtime::Handle::current());
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    f.imap
        .add_message("INBOX", "joined@example.net", "Joined News", "Held.");
    let logins = f.imap.logins();
    let (sync, ()) = tokio::join!(
        f.call("mail_sync_account", json!({ "accountId": id })),
        async {
            wait_until("the Sync joined", || f.mail.joined_background_syncs() == 1).await;
            release.notify_one();
        }
    );
    assert_eq!(sync["status"], "completed");
    assert_eq!(f.imap.logins(), logins, "the Sync ran no sync of its own");
    assert!(f
        .inbox_subjects(id)
        .await
        .contains(&"Joined News".to_owned()));
    // Once it is done, Sync runs by itself.
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    f.mail.stop_background_sync().await;
    f.mail
        .start_background_sync(fast_background(), &tokio::runtime::Handle::current());

    // The password changes on the mail server: the background sync's refusal
    // records Password Needed but, with nobody there, keeps the saved
    // password (only a Sync the person presses removes it).
    f.imap.add_user(ADA, NEW_PASSWORD);
    f.wait_for_status("password_needed").await;
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD)
    );
    // Not tried again.
    let connections = f.imap.connections();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(f.imap.connections(), connections, "tried again");
    // A Sync pressed now handles the refusal: the password is removed.
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    assert_eq!(f.saved(id, SecretKind::ImapPassword), None);

    // Changing the password: background sync resumes.
    f.call(
        "account_change_password",
        json!({ "accountId": id, "password": NEW_PASSWORD }),
    )
    .await;
    f.imap
        .add_message("INBOX", "m3@example.net", "Back Again", "Hello.");
    f.wait_for_subject(id, "Back Again").await;

    // Stopped (as at exit): nothing syncs afterwards.
    tokio::time::timeout(DEADLINE, f.mail.stop_background_sync())
        .await
        .expect("background sync stops");
    assert!(!f.mail.background_sync_running());
    let logins = f.imap.logins();
    f.imap
        .add_message("INBOX", "m4@example.net", "Too Late", "After stop.");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(f.imap.logins(), logins, "no sync after stop");
    assert!(!f.inbox_subjects(id).await.contains(&"Too Late".to_owned()));
    // Stopping again does nothing; without an engine nothing starts.
    f.mail.stop_background_sync().await;
    let none = MailHost::new(None);
    none.start_background_sync(fast_background(), &tokio::runtime::Handle::current());
    assert!(!none.background_sync_running());
}

/// An account showing Password Needed after a restart is not synced by itself
/// (the saved password is kept after a plain `NO`, and is not tried again and
/// again); a Sync that works makes it take part again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_sync_skips_an_account_showing_password_needed() {
    let mut f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.imap.set_login_reply(Some("NO Login failed."));
    let e = f
        .fail("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(code(&e), "mail_authentication_failed");
    f.reopen();
    assert_eq!(f.list().await[0]["state"]["status"], "password_needed");
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD),
        "a plain NO keeps the password"
    );
    f.mail
        .start_background_sync(fast_background(), &tokio::runtime::Handle::current());
    let connections = f.imap.connections();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(f.imap.connections(), connections, "tried by itself");
    // The mailbox works again and Sync is pressed: it takes part again.
    f.imap.set_login_reply(None);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    f.imap
        .add_message("INBOX", "m2@example.net", "Fresh News", "Just in.");
    f.wait_for_subject(id, "Fresh News").await;
    f.mail.stop_background_sync().await;
}

/// A plain `NO` met by a background sync records Password Needed and parks
/// the account (its saved password kept, not tried again); a Sync pressed
/// once the mailbox works again brings it back into background sync.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_that_works_brings_back_an_account_parked_in_the_background() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.mail
        .start_background_sync(fast_background(), &tokio::runtime::Handle::current());
    f.wait_for_subject(id, "Welcome").await;
    f.imap.set_login_reply(Some("NO Login failed."));
    f.wait_for_status("password_needed").await;
    assert_eq!(
        f.saved(id, SecretKind::ImapPassword).as_deref(),
        Some(ADA_PASSWORD),
        "a plain NO keeps the password"
    );
    let offered = f.imap.passwords_offered().len();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(f.imap.passwords_offered().len(), offered, "tried again");
    f.imap.set_login_reply(None);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    f.imap
        .add_message("INBOX", "m2@example.net", "Fresh News", "Just in.");
    f.wait_for_subject(id, "Fresh News").await;
    f.mail.stop_background_sync().await;
}

/// Sync of another account pressed while a background sync runs is never
/// told a sync is running: the background sync gives way and the Sync runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_of_another_account_makes_the_background_sync_give_way() {
    let f = fixture().await;
    let ada = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    let (reached, release) = f.imap.hold("LIST");
    f.mail
        .start_background_sync(one_background(), &tokio::runtime::Handle::current());
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync of Ada's account started");
    assert!(f.mail.sync_running());
    // Bob's account, added while it runs (not yet seen by background sync).
    f.imap.add_user(BOB, BOB_PASSWORD);
    let mut bob_args = f.add_args(BOB_PASSWORD);
    bob_args["email"] = json!(BOB);
    bob_args["displayName"] = json!("Bob");
    let bob = num(&f.call("account_add", bob_args).await["id"]);
    let sync = f
        .call("mail_sync_account", json!({ "accountId": bob }))
        .await;
    assert_eq!(sync["status"], "completed");
    assert!(!f.mail.sync_running());
    // Ada's account kept the state it had: giving way records nothing.
    let list = f.list().await;
    let ada_state = list
        .iter()
        .find(|a| num(&a["id"]) == ada)
        .map(|a| a["state"]["status"].clone());
    assert_eq!(ada_state, Some(json!("connected")));
    release.notify_one();
    f.mail.stop_background_sync().await;
}

/// A background sync waiting for the password lock (here a Server Settings
/// check of Ada's account holds it) does not hold the sync slot, so a Sync
/// of Bob's account pressed meanwhile is never told a sync is running: it
/// waits for the check like any Sync, then runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_sync_waiting_for_the_password_lock_does_not_hold_the_slot() {
    let f = fixture().await;
    let ada = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.imap.add_user(BOB, BOB_PASSWORD);
    let mut bob_args = f.add_args(BOB_PASSWORD);
    bob_args["email"] = json!(BOB);
    bob_args["displayName"] = json!("Bob");
    let bob = num(&f.call("account_add", bob_args).await["id"]);
    // The check reaches the new server and is held there, under the lock.
    let (reached, release) = f.imap2.hold("LIST");
    let mail = f.mail.clone();
    let args = servers(ada, "127.0.0.1", f.imap2.port(), "127.0.0.1", f.smtp.port());
    let updating =
        tokio::spawn(
            async move { accounts::dispatch(&mail, "account_update_servers", args).await },
        );
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("the check reached the new server");
    f.mail
        .start_background_sync(one_background(), &tokio::runtime::Handle::current());
    // Time for the background sync to start and wait for the lock.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!f.mail.sync_running(), "waiting for the lock holds no slot");
    let mail = f.mail.clone();
    let syncing = tokio::spawn(async move {
        mail::dispatch(&mail, "mail_sync_account", json!({ "accountId": bob })).await
    });
    // Longer than a press waits for a background sync to give way.
    tokio::time::sleep(wemailit_core::background::GIVE_WAY_WAIT + Duration::from_secs(1)).await;
    release.notify_one();
    updating.await.unwrap().unwrap();
    let sync = syncing.await.unwrap().expect("not told a sync is running");
    assert_eq!(sync["status"], "completed");
    f.mail.stop_background_sync().await;
}

/// Before the app exits, background sync is stopped: its running sync ends
/// (keeping what it synced) and the exit then waits only for mail work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn winding_down_for_exit_stops_background_sync() {
    let f = fixture().await;
    num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    assert!(!f.mail.needs_wind_down());
    let (reached, release) = f.imap.hold("LIST");
    f.mail
        .start_background_sync(one_background(), &tokio::runtime::Handle::current());
    tokio::time::timeout(DEADLINE, reached.notified())
        .await
        .expect("a background sync started");
    assert!(f.mail.needs_wind_down());
    let idle = tokio::time::timeout(
        DEADLINE,
        f.mail
            .wind_down(Duration::from_secs(10), Duration::from_secs(1)),
    )
    .await
    .expect("winding down ends");
    assert!(idle, "no mail work was running");
    assert!(!f.mail.background_sync_running());
    assert!(!f.mail.sync_running(), "the running sync ended");
    assert!(!f.mail.needs_wind_down());
    release.notify_one();
}

// ---------------------------------------------------------------------------
// How often mail syncs by itself (Settings, Mail)
// ---------------------------------------------------------------------------

fn unix_now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// The choice is read, saved to the data directory, kept across a restart
/// and checked strictly; an unknown name or an unknown field is refused and
/// changes nothing; a damaged file is ignored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sync_choice_is_saved_kept_and_checked() {
    let mut f = fixture().await;
    let file = f.dir.join(mail::SYNC_SETTINGS_FILE);
    f.mail.set_settings_file(file.clone());
    let settings = f.call("mail_sync_settings", json!({})).await;
    assert_eq!(settings["choice"], "every5", "{settings}");
    assert_eq!(settings["serverMinutes"], 5);
    let names: Vec<&str> = settings["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["choice"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["every5", "every15", "every30", "manual"]);
    assert!(!file.exists(), "nothing is written until a choice is made");

    let saved = f
        .call(
            "mail_set_sync_settings",
            json!({ "request": { "choice": "every30" } }),
        )
        .await;
    assert_eq!(saved["choice"], "every30");
    assert!(file.is_file());
    assert_eq!(f.mail.sync_choice().as_str(), "every30");

    for bad in [
        json!({ "request": { "choice": "every10" } }),
        json!({ "request": { "choice": "Every5" } }),
        json!({ "request": { "choice": "every5", "extra": 1 } }),
        json!({ "request": {} }),
        json!({}),
    ] {
        let e = f.fail("mail_set_sync_settings", bad.clone()).await;
        assert_eq!((code(&e), e.status), ("invalid_body", 400), "{bad}");
    }
    assert_eq!(f.mail.sync_choice().as_str(), "every30", "unchanged");

    // A restart reads it again.
    f.reopen();
    f.mail.set_settings_file(file.clone());
    let settings = f.call("mail_sync_settings", json!({})).await;
    assert_eq!(settings["choice"], "every30");

    // A damaged or foreign file is ignored: the default applies.
    std::fs::write(&file, b"{\"choice\":\"every1\"}").unwrap();
    f.reopen();
    f.mail.set_settings_file(file.clone());
    assert_eq!(f.mail.sync_choice().as_str(), "every5");
    std::fs::write(&file, vec![b' '; 4096]).unwrap();
    f.reopen();
    f.mail.set_settings_file(file);
    assert_eq!(f.mail.sync_choice().as_str(), "every5");
}

/// "Only When I Press Sync" syncs nothing by itself and shows no next time;
/// Every 5 Minutes syncs and then waits five minutes (the app's own interval
/// is a floor, never a ceiling); a changed choice is planned from the last
/// sync; Sync pressed works with every choice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_sync_follows_the_choice_and_reports_the_next_time() {
    let f = fixture().await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call(
        "mail_set_sync_settings",
        json!({ "request": { "choice": "manual" } }),
    )
    .await;
    f.mail
        .start_background_sync(fast_background(), &tokio::runtime::Handle::current());
    let connections = f.imap.connections();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(f.imap.connections(), connections, "synced by itself");
    assert_eq!(f.inbox_subjects(id).await, Vec::<String>::new());
    let status = f.call("mail_sync_status", json!({})).await;
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["nextSyncAt"], Value::Null);
    assert_eq!(status["intervalMinutes"], Value::Null);
    assert_eq!(status["lastSyncedAt"], Value::Null);

    // Sync pressed works with "Only When I Press Sync".
    let sync = f
        .call("mail_sync_account", json!({ "accountId": id }))
        .await;
    assert_eq!(sync["status"], "completed");
    let status = f.call("mail_sync_status", json!({})).await;
    let last = status["lastSyncedAt"].as_i64().expect("a last sync");
    assert!((unix_now() - last).abs() < 60, "{status}");

    // Every 15 Minutes: the account is synced by itself after the refresh,
    // then the next sync is about 15 minutes away (not the app's 1 s; the
    // default, Every 5 Minutes, would follow the app's own interval).
    f.call(
        "mail_set_sync_settings",
        json!({ "request": { "choice": "every15" } }),
    )
    .await;
    f.imap
        .add_message("INBOX", "m2@example.net", "Fresh News", "Just in.");
    f.wait_for_subject(id, "Fresh News").await;
    let started = std::time::Instant::now();
    let next = loop {
        let status = f.call("mail_sync_status", json!({})).await;
        assert_eq!(status["intervalMinutes"], 15, "{status}");
        if let Some(next) = status["nextSyncAt"].as_i64() {
            if status["running"] == false {
                break next;
            }
        }
        assert!(started.elapsed() < DEADLINE, "no next time: {status}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let wait = next - unix_now();
    assert!((700..=1100).contains(&wait), "next in {wait} s");

    // Every 30 Minutes: planned from that sync, within the refresh.
    f.call(
        "mail_set_sync_settings",
        json!({ "request": { "choice": "every30" } }),
    )
    .await;
    let started = std::time::Instant::now();
    loop {
        let status = f.call("mail_sync_status", json!({})).await;
        let replanned = status["intervalMinutes"] == 30
            && status["nextSyncAt"]
                .as_i64()
                .is_some_and(|next| next - unix_now() > 1500);
        if replanned {
            break;
        }
        assert!(started.elapsed() < DEADLINE, "not replanned: {status}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Stopped: no next time any more.
    f.mail.stop_background_sync().await;
    let status = f.call("mail_sync_status", json!({})).await;
    assert_eq!(status["nextSyncAt"], Value::Null);
    assert_eq!(status["running"], false);
}

/// A new incoming host resets the account's own filter server to the
/// default (the new IMAP host): the saved password no longer goes to a filter
/// host chosen for the old server. The confirmation shows that move too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_incoming_host_resets_the_filter_server() {
    let f = fixture().await;
    let confirm = TestConfirm::answering(true);
    f.mail.set_server_confirm(confirm.clone());
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    let saved = f
        .call(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "sieve.example.net", "port": 4190 } }),
        )
        .await;
    assert_eq!(
        saved["filterServer"],
        json!({ "host": "sieve.example.net", "port": 4190 })
    );

    // Another port on the same IMAP host: the filter server is kept.
    let saved = f
        .call(
            "account_update_servers",
            servers(id, "127.0.0.1", f.imap2.port(), "127.0.0.1", f.smtp.port()),
        )
        .await;
    assert_eq!(
        saved["account"]["filterServer"],
        json!({ "host": "sieve.example.net", "port": 4190 })
    );

    // A new IMAP host: asked (with the filter server's move), saved, and the
    // filter server is the default again.
    let saved = f
        .call(
            "account_update_servers",
            servers(id, "localhost", f.imap2.port(), "127.0.0.1", f.smtp.port()),
        )
        .await;
    assert_eq!(saved["account"]["filterServer"], Value::Null);
    assert_eq!(f.list().await[0]["filterServer"], Value::Null);
    let asked = confirm.asked();
    let last = asked.last().unwrap();
    assert_eq!(
        last.filters,
        Some(HostMove {
            from: "sieve.example.net".to_owned(),
            to: "localhost".to_owned(),
        })
    );
    assert!(
        last.text()
            .contains("Filter server, saved:\nsieve.example.net\nFilter server, new:\nlocalhost"),
        "{}",
        last.text()
    );
}

/// A confirmation that waits until it is let go, answering yes.
#[derive(Debug, Default)]
struct HeldConfirm {
    state: Mutex<(bool, bool)>,
    changed: std::sync::Condvar,
}

impl HeldConfirm {
    /// Waits (blocking) until a confirmation is open.
    fn wait_open(&self) {
        let guard = self.state.lock().unwrap();
        let (_guard, timeout) = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(10), |s| !s.0)
            .unwrap();
        assert!(!timeout.timed_out(), "no confirmation was opened");
    }

    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

impl ServerConfirm for HeldConfirm {
    fn confirm(&self, _change: &HostChange) -> bool {
        let mut guard = self.state.lock().unwrap();
        guard.0 = true;
        self.changed.notify_all();
        let (_guard, _) = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(30), |s| !s.1)
            .unwrap();
        true
    }
}

/// Only one native confirmation of a new filter host at a time: while one
/// is open, a second filter server change (or a server check) is busy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_host_confirmation_is_not_stacked() {
    let f = fixture().await;
    let confirm = Arc::new(HeldConfirm::default());
    f.mail.set_server_confirm(confirm.clone());
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    let mail = f.mail.clone();
    let first = tokio::spawn(async move {
        accounts::dispatch(
            &mail,
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "sieve.example.net", "port": 4190 } }),
        )
        .await
    });
    let waiting = confirm.clone();
    tokio::task::spawn_blocking(move || waiting.wait_open())
        .await
        .unwrap();
    let e = f
        .fail(
            "account_set_filter_server",
            json!({ "accountId": id, "server": { "host": "sieve2.example.net", "port": 4190 } }),
        )
        .await;
    assert_eq!(code(&e), "mail_busy", "{e:?}");
    let e = f
        .fail(
            "account_update_servers",
            servers(id, "localhost", f.imap.port(), "127.0.0.1", f.smtp.port()),
        )
        .await;
    assert_eq!(code(&e), "mail_busy", "{e:?}");
    confirm.release();
    let saved = first.await.unwrap().unwrap();
    assert_eq!(
        saved["filterServer"],
        json!({ "host": "sieve.example.net", "port": 4190 })
    );
}
