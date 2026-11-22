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
    smtp: FakeSmtp,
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

async fn fakes() -> (FakeImap, FakeSmtp, TestHooks) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_message("INBOX", "m1@example.net", "Welcome", "Hello.");
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![(ADA.to_owned(), ADA_PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let hooks = TestHooks::trust_roots(&[
        imap.certificate_der().to_vec(),
        smtp.certificate_der().to_vec(),
    ])
    .unwrap();
    (imap, smtp, hooks)
}

async fn fixture_with(
    policy: Policy,
    secrets: HostSecrets,
    store: Arc<dyn SecretStore>,
) -> Fixture {
    let (imap, smtp, hooks) = fakes().await;
    let dir = test_dir("account-commands");
    let host = engine_host::open_with_hooks(
        paths::prepare(dir.clone()).unwrap(),
        secrets,
        HtmlWorker::InProcess,
        hooks,
    )
    .unwrap();
    let engine = host.engine().clone();
    Fixture {
        imap,
        smtp,
        mail: MailHost::with_policy(Some(engine), policy),
        secrets: store,
        host: Some(host),
        dir,
    }
}

async fn fixture() -> Fixture {
    let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    fixture_with(Policy::desktop(), HostSecrets::Other(store.clone()), store).await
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

    let e = f
        .fail(
            "account_change_password",
            json!({ "accountId": id, "password": "still-wrong" }),
        )
        .await;
    assert_eq!(field(&e), ("password".to_owned(), "rejected".to_owned()));
    let key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::ImapPassword);
    assert_eq!(
        f.secrets.get(&key).unwrap().unwrap().expose(),
        ADA_PASSWORD,
        "a refused password is not saved"
    );

    let changed = f
        .call(
            "account_change_password",
            json!({ "accountId": id, "password": NEW_PASSWORD, "smtpPassword": "Sending-1" }),
        )
        .await;
    assert!(!changed.to_string().contains(NEW_PASSWORD));
    assert_eq!(changed["state"]["status"], "connected");
    assert_eq!(f.secrets.get(&key).unwrap().unwrap().expose(), NEW_PASSWORD);
    let smtp_key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::SmtpPassword);
    assert_eq!(
        f.secrets.get(&smtp_key).unwrap().unwrap().expose(),
        "Sending-1"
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
    assert!(f.secrets.get(&smtp_key).unwrap().is_none());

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
    let f = fixture_with(policy, HostSecrets::Other(store.clone()), store).await;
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
    assert_eq!(
        f.imap.passwords_offered().len(),
        logins,
        "nothing was tried"
    );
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
        Policy::desktop(),
        HostSecrets::CredentialManager(store.clone()),
        dyn_store,
    )
    .await;
    let id = num(&f.call("account_add", f.add_args(ADA_PASSWORD)).await["id"]);
    f.call(
        "account_change_password",
        json!({ "accountId": id, "password": ADA_PASSWORD, "smtpPassword": "Sending-1" }),
    )
    .await;
    let key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::ImapPassword);
    assert!(f.secrets.get(&key).unwrap().is_some());
    f.call("account_remove", json!({ "accountId": id })).await;
    assert!(f.secrets.get(&key).unwrap().is_none());
    let smtp_key = SecretKey::new(OwnerId::local(), AccountId(id), SecretKind::SmtpPassword);
    assert!(f.secrets.get(&smtp_key).unwrap().is_none());
}
