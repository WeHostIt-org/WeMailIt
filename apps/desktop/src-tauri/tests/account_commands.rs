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
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeSmtp, FakeSmtpOptions};
use wemailit_core::{
    AccountId, HtmlWorker, MemorySecretStore, OwnerId, SecretKey, SecretKind, SecretStore,
    TestHooks,
};
use wemailit_desktop_lib::commands::accounts;
use wemailit_desktop_lib::commands::error::CommandError;
use wemailit_desktop_lib::commands::limits::{Policy, WindowLimit};
use wemailit_desktop_lib::commands::mail;
use wemailit_desktop_lib::commands::MailHost;
use wemailit_desktop_lib::engine_host::{self, EngineHost, HostSecrets};
use wemailit_desktop_lib::paths;

const ADA: &str = "ada@example.com";
const ADA_PASSWORD: &str = "Ada-Mailbox-Secret-1";
const NEW_PASSWORD: &str = "Ada-Mailbox-Secret-2";
/// A mailbox password the outgoing server does not take.
const IMAP_ONLY: &str = "Ada-Reading-Only-3";
/// A separate sending password (only the outgoing server takes it).
const SENDING: &str = "Ada-Sending-Secret-4";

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

/// Removing an account through the command leaves nothing in Windows
/// Credential Manager (only `WeMailIt-Test-` targets are written).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_leaves_nothing_in_credential_manager() {
    use wemailit_desktop_lib::secrets::CredentialManagerStore;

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
