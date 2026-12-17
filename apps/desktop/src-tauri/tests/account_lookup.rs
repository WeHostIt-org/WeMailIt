//! `account_lookup` (account setup from an email address) and the Login Name of
//! `account_add`, end to end through `dispatch`, as the Tauri wrappers call
//! them.
//!
//! Nothing here reaches the internet: the published file is served by a local
//! https site on 127.0.0.1 (`FakeSettingsSite`), which the engine may fetch
//! from only through the test-only `TestHooks::allow_feed_loopback_port`, and
//! every name is answered from the test-only `TestHooks::with_feed_names`.
//! Suggested servers are only resolved, never connected to.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeSettingsSite, FakeSmtp, FakeSmtpOptions};
use wemailit_core::{HtmlWorker, MemorySecretStore, SecretStore, TestHooks};
use wemailit_desktop_lib::commands::accounts;
use wemailit_desktop_lib::commands::error::CommandError;
use wemailit_desktop_lib::commands::limits::Policy;
use wemailit_desktop_lib::commands::mail;
use wemailit_desktop_lib::commands::MailHost;
use wemailit_desktop_lib::engine_host::{self, EngineHost, HostSecrets};
use wemailit_desktop_lib::paths;

const FIRST: &str = "/mail/config-v1.1.xml?emailaddress=priya%40example.test";
const SECOND: &str = "/.well-known/autoconfig/mail/config-v1.1.xml";

fn file(imap_host: &str, smtp_host: &str, username: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<clientConfig version="1.1"><emailProvider id="example.test">
<incomingServer type="imap"><hostname>{imap_host}</hostname><port>993</port><socketType>SSL</socketType><username>{username}</username><authentication>password-cleartext</authentication></incomingServer>
<incomingServer type="imap"><hostname>{imap_host}</hostname><port>143</port><socketType>plain</socketType><username>{username}</username><authentication>password-cleartext</authentication></incomingServer>
<outgoingServer type="smtp"><hostname>{smtp_host}</hostname><port>587</port><socketType>STARTTLS</socketType><username>{username}</username><authentication>password-cleartext</authentication></outgoingServer>
</emailProvider></clientConfig>"#
    )
}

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
    site: FakeSettingsSite,
    mail: MailHost,
    host: Option<EngineHost>,
    dir: PathBuf,
    store: Arc<dyn SecretStore>,
    hooks: TestHooks,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.host.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A desktop engine that may fetch from the site, with `names` for every name
/// and `extra` certificates trusted (the fake mail servers').
async fn fixture(names: &[(&str, &str)], extra: &[Vec<u8>]) -> Fixture {
    fixture_with(names, extra, None, None).await
}

/// [`fixture`], where the mail connections and Detect Settings resolve names
/// with `mail_names` instead (a name that answers one thing to the lookup and
/// another at connection time), and Detect Settings uses `detect_ports`.
async fn fixture_with(
    names: &[(&str, &str)],
    extra: &[Vec<u8>],
    mail_names: Option<&[(&str, &str)]>,
    detect_ports: Option<(u16, u16)>,
) -> Fixture {
    let site = FakeSettingsSite::start(&["autoconfig.example.test", "example.test"]).await;
    let names: Vec<(&str, IpAddr)> = names.iter().map(|(n, a)| (*n, ip(a))).collect();
    let mut roots = vec![site.certificate_der().to_vec()];
    roots.extend(extra.iter().cloned());
    let mut hooks = TestHooks::trust_roots(&roots)
        .unwrap()
        .allow_feed_loopback_port(site.port())
        .with_feed_names(&names);
    if let Some(mail_names) = mail_names {
        let mail_names: Vec<(&str, IpAddr)> = mail_names.iter().map(|(n, a)| (*n, ip(a))).collect();
        hooks = hooks.with_mail_names(&mail_names);
    }
    if let Some((imap, smtp)) = detect_ports {
        hooks = hooks.with_detect_ports(imap, smtp);
    }
    let dir = test_dir("account-lookup");
    let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let (host, mail) = open(&dir, &store, hooks.clone());
    Fixture {
        site,
        mail,
        host: Some(host),
        dir,
        store,
        hooks,
    }
}

/// Opens the desktop engine kept in `dir` (again, after a restart).
fn open(
    dir: &std::path::Path,
    store: &Arc<dyn SecretStore>,
    hooks: TestHooks,
) -> (EngineHost, MailHost) {
    let host = engine_host::open_with_hooks(
        paths::prepare(dir.to_path_buf()).unwrap(),
        HostSecrets::Other(store.clone()),
        HtmlWorker::InProcess,
        hooks,
    )
    .unwrap();
    let mail = MailHost::with_policy(Some(host.engine().clone()), Policy::desktop());
    (host, mail)
}

const NAMES: &[(&str, &str)] = &[
    ("autoconfig.example.test", "127.0.0.1"),
    ("example.test", "127.0.0.1"),
    ("mail.example.test", "93.184.216.34"),
    ("imap.provider.test", "93.184.216.35"),
    ("intranet.example.test", "10.0.0.5"),
];

async fn call(mail: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    accounts::dispatch(mail, name, args).await
}

fn field(e: &CommandError) -> (String, String) {
    let f = &e.fields.as_ref().expect("a field problem")[0];
    (f.field.clone(), f.code.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn published_settings_are_a_suggestion_with_their_source() {
    let f = fixture(NAMES, &[]).await;
    f.site.serve(
        FIRST,
        &file("mail.example.test", "mail.example.test", "%EMAILADDRESS%"),
    );
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": " priya@Example.TEST " }),
    )
    .await
    .unwrap();
    assert_eq!(view["domain"], "example.test");
    let found = &view["found"];
    assert_eq!(found["source"], "autoconfig_host");
    assert_eq!(
        found["sourceAddress"],
        format!(
            "https://autoconfig.example.test:{}/mail/config-v1.1.xml",
            f.site.port()
        )
    );
    assert_eq!(
        found["imap"],
        json!({ "host": "mail.example.test", "port": 993, "security": "tls",
                "place": "in_domain", "addresses": "public", "username": null })
    );
    assert_eq!(found["smtp"]["port"], 587);
    assert_eq!(found["smtp"]["security"], "starttls");
    // The plain-text IMAP entry was left out (D7).
    assert_eq!(found["refused"], 1);
    assert_eq!(view["tried"], json!([]));
    // Only source 1 was asked; nothing was signed in to.
    assert_eq!(f.site.requests(), 1);
    assert_eq!(
        call(&f.mail, "account_list", json!({})).await.unwrap(),
        json!([])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_server_is_kept_but_marked_and_a_server_elsewhere_is_named() {
    // Condition 3: on this computer a server on a private address is flagged
    // (the form asks its own confirmation), never dropped silently or allowed.
    let f = fixture(NAMES, &[]).await;
    f.site.serve(
        FIRST,
        &file("intranet.example.test", "imap.provider.test", "priya"),
    );
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    let found = &view["found"];
    assert_eq!(found["imap"]["host"], "intranet.example.test");
    assert_eq!(found["imap"]["addresses"], "not_public");
    assert_eq!(found["imap"]["place"], "in_domain");
    // Condition 2: another domain is marked as elsewhere.
    assert_eq!(found["smtp"]["host"], "imap.provider.test");
    assert_eq!(found["smtp"]["place"], "elsewhere");
    assert_eq!(found["smtp"]["addresses"], "public");
    // D8: the login name the file names.
    assert_eq!(found["imap"]["username"], "priya");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_published_lists_what_was_tried() {
    let f = fixture(NAMES, &[]).await;
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    assert_eq!(view["found"], Value::Null);
    assert_eq!(
        view["tried"],
        json!([
            { "source": "autoconfig_host", "problem": "not_published" },
            { "source": "well_known", "problem": "not_published" },
        ])
    );
    assert_eq!(f.site.requests(), 2);
    // The web site's file is used when autoconfig has none.
    f.site.serve(
        SECOND,
        &file("mail.example.test", "mail.example.test", "%EMAILADDRESS%"),
    );
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    assert_eq!(view["found"]["source"], "well_known");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_address_that_is_not_one_asks_nothing() {
    let f = fixture(NAMES, &[]).await;
    for email in ["nobody", "a@localhost", "a@10.0.0.1", "a b@example.test"] {
        let e = call(&f.mail, "account_lookup", json!({ "email": email }))
            .await
            .unwrap_err();
        assert_eq!(
            field(&e),
            ("email".to_owned(), "invalid".to_owned()),
            "{email}"
        );
    }
    // Unknown arguments (such as a private-network allowance) are refused.
    let e = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test", "privateNetwork": true }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_body");
    assert_eq!(f.site.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_ends_a_running_lookup() {
    let f = fixture(NAMES, &[]).await;
    f.site.hold(true);
    let mail = f.mail.clone();
    let running = tokio::spawn(async move {
        call(
            &mail,
            "account_lookup",
            json!({ "email": "priya@example.test" }),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while f.site.requests() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the site was asked");
    assert_eq!(
        call(&f.mail, "account_add_cancel", json!({}))
            .await
            .unwrap(),
        Value::Null
    );
    let e = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("stopped at once")
        .unwrap()
        .unwrap_err();
    assert_eq!((e.code.as_str(), e.status), ("conflict", 409));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_login_name_signs_in_to_both_servers() {
    const PASSWORD: &str = "Priya-Mailbox-Secret-1";
    let imap = FakeImap::start().await;
    imap.add_user("priya", PASSWORD);
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![("priya".to_owned(), PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let mut f = fixture(
        NAMES,
        &[
            imap.certificate_der().to_vec(),
            smtp.certificate_der().to_vec(),
        ],
    )
    .await;
    let args = |username: Value| {
        json!({
            "displayName": "Priya",
            "email": "priya@example.test",
            "password": PASSWORD,
            "imap": { "host": "127.0.0.1", "port": imap.port(), "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": smtp.port(), "security": "tls" },
            "username": username,
        })
    };
    // Not one plain line: refused before anything is contacted.
    for bad in [
        json!("two words"),
        json!("x".repeat(257)),
        json!("tab\there"),
    ] {
        let e = call(&f.mail, "account_add", args(bad)).await.unwrap_err();
        assert_eq!(field(&e), ("username".to_owned(), "invalid".to_owned()));
    }
    assert_eq!(imap.connections(), 0);
    // Without it the address is used, which these servers refuse.
    let e = call(&f.mail, "account_add", args(Value::Null))
        .await
        .unwrap_err();
    assert_eq!(e.code.as_str(), "mail_authentication_failed");
    // With it, both servers take it.
    let added = call(&f.mail, "account_add", args(json!("priya")))
        .await
        .unwrap();
    assert_eq!(added["email"], "priya@example.test");
    assert_eq!(added["state"]["status"], "connected");

    // Kept: after a restart the account still signs in with it (these servers
    // refuse the address), here by a sync.
    let id = added["id"]
        .as_str()
        .map_or_else(|| added["id"].as_i64().unwrap(), |s| s.parse().unwrap());
    let old = f.host.take();
    f.mail = MailHost::with_policy(None, Policy::desktop());
    drop(old);
    let (host, mail) = open(&f.dir, &f.store, f.hooks.clone());
    f.host = Some(host);
    f.mail = mail;
    let logins = imap.logins();
    let sync = mail::dispatch(&f.mail, "mail_sync_account", json!({ "accountId": id }))
        .await
        .unwrap();
    assert_eq!(sync["status"], "completed", "{sync}");
    assert!(imap.logins() > logins);
}

/// A looked-up name that answered a public address to the lookup and a
/// private one when it is connected to (sec L2).
const REBOUND: &[(&str, &str)] = &[
    ("autoconfig.example.test", "127.0.0.1"),
    ("example.test", "127.0.0.1"),
    ("imap.example.test", "93.184.216.35"),
];
const REBOUND_AT_CONNECT: &[(&str, &str)] = &[("imap.example.test", "127.0.0.1")];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_looked_up_server_now_on_a_private_address_needs_the_tick() {
    const PASSWORD: &str = "Priya-Mailbox-Secret-2";
    let imap = FakeImap::start_for(&["imap.example.test"]).await;
    imap.add_user("priya@example.test", PASSWORD);
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![("priya@example.test".to_owned(), PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let f = fixture_with(
        REBOUND,
        &[
            imap.certificate_der().to_vec(),
            smtp.certificate_der().to_vec(),
        ],
        Some(REBOUND_AT_CONNECT),
        None,
    )
    .await;
    // The lookup saw a public address.
    f.site.serve(
        FIRST,
        &file("imap.example.test", "imap.example.test", "%EMAILADDRESS%"),
    );
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    assert_eq!(view["found"]["imap"]["addresses"], "public");
    let args = |private_network: bool| {
        let private: &[&str] = if private_network {
            &["imap.example.test"]
        } else {
            &[]
        };
        json!({
            "displayName": "Priya",
            "email": "priya@example.test",
            "password": PASSWORD,
            "imap": { "host": "imap.example.test", "port": imap.port(), "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": smtp.port(), "security": "tls" },
            "lookedUp": { "hosts": ["imap.example.test", "imap.example.test"], "privateHosts": private },
        })
    };
    // Now it points to this computer: refused at the connection, without the tick.
    let e = call(&f.mail, "account_add", args(false)).await.unwrap_err();
    assert_eq!(
        field(&e),
        ("imap.host".to_owned(), "not_allowed".to_owned())
    );
    assert!(
        e.message.contains("now points to a private network"),
        "{}",
        e.message
    );
    assert_eq!(imap.connections(), 0, "nothing was connected to");
    assert_eq!(
        call(&f.mail, "account_list", json!({})).await.unwrap(),
        json!([])
    );
    // The rule held for that add only: with the tick, the same server is used.
    let added = call(&f.mail, "account_add", args(true)).await.unwrap();
    assert_eq!(added["state"]["status"], "connected");
    // More than two hosts, or one that is not a host name, is not an answer.
    let mut bad = args(false);
    bad["lookedUp"]["hosts"] = json!(["a.example.test", "b.example.test", "c.example.test"]);
    let e = call(&f.mail, "account_add", bad).await.unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_body");
    // The old single flag is not an answer any more: the tick is per host.
    let mut old = args(false);
    old["lookedUp"] = json!({ "hosts": ["imap.example.test"], "privateNetwork": true });
    let e = call(&f.mail, "account_add", old).await.unwrap_err();
    assert_eq!(e.code.as_str(), "invalid_body");
}

/// A published file whose IMAP and SMTP entries name different login names,
/// so the form fills none in and the person types one (sec N1).
fn file_two_logins(imap_host: &str, smtp_host: &str, imap_user: &str, smtp_user: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<clientConfig version="1.1"><emailProvider id="example.test">
<incomingServer type="imap"><hostname>{imap_host}</hostname><port>993</port><socketType>SSL</socketType><username>{imap_user}</username><authentication>password-cleartext</authentication></incomingServer>
<outgoingServer type="smtp"><hostname>{smtp_host}</hostname><port>465</port><socketType>SSL</socketType><username>{smtp_user}</username><authentication>password-cleartext</authentication></outgoingServer>
</emailProvider></clientConfig>"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_login_name_keeps_the_looked_up_hosts_public_only() {
    // Sec N1: after Use These Settings the person types the Login Name (the
    // file named two different ones). The form still sends the unchanged
    // looked-up hosts, so a name now pointing to this computer is refused
    // without the private-address tick.
    const PASSWORD: &str = "Priya-Mailbox-Secret-3";
    let imap = FakeImap::start_for(&["imap.example.test"]).await;
    imap.add_user("priya", PASSWORD);
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![("priya".to_owned(), PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let f = fixture_with(
        REBOUND,
        &[
            imap.certificate_der().to_vec(),
            smtp.certificate_der().to_vec(),
        ],
        Some(REBOUND_AT_CONNECT),
        None,
    )
    .await;
    f.site.serve(
        FIRST,
        &file_two_logins(
            "imap.example.test",
            "imap.example.test",
            "priya-in",
            "priya-out",
        ),
    );
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    let found = &view["found"];
    assert_eq!(found["imap"]["addresses"], "public");
    assert_eq!(found["imap"]["username"], "priya-in");
    assert_eq!(found["smtp"]["username"], "priya-out");
    let args = |private: &[&str]| {
        json!({
            "displayName": "Priya",
            "email": "priya@example.test",
            "password": PASSWORD,
            "imap": { "host": "imap.example.test", "port": imap.port(), "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": smtp.port(), "security": "tls" },
            "username": "priya",
            "lookedUp": { "hosts": ["imap.example.test"], "privateHosts": private },
        })
    };
    let e = call(&f.mail, "account_add", args(&[])).await.unwrap_err();
    assert_eq!(
        field(&e),
        ("imap.host".to_owned(), "not_allowed".to_owned())
    );
    assert_eq!(imap.connections(), 0, "nothing was connected to");
    // Sec N5: a tick that named another host does not free this one.
    let e = call(&f.mail, "account_add", args(&["mail.example.test"]))
        .await
        .unwrap_err();
    assert_eq!(
        field(&e),
        ("imap.host".to_owned(), "not_allowed".to_owned())
    );
    assert_eq!(imap.connections(), 0, "nothing was connected to");
    // The tick that named it does.
    let added = call(&f.mail, "account_add", args(&["imap.example.test"]))
        .await
        .unwrap();
    assert_eq!(added["state"]["status"], "connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_then_a_second_add_of_the_same_host_keeps_it_public_only() {
    // Sec N3: an add of looked-up host H waits on its incoming server; Stop
    // frees the check at once, and a second add of H starts straight away.
    // The stopped add's requirement ending must not lift the second one's.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let reached = Arc::new(tokio::sync::Notify::new());
    let reached_in = reached.clone();
    let accepting = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = silent.accept().await {
            held.push(socket);
            reached_in.notify_one();
        }
    });
    let imap = FakeImap::start_for(&["imap.example.test"]).await;
    imap.add_user("priya@example.test", "Priya-Mailbox-Secret-4");
    let f = fixture_with(
        REBOUND,
        &[imap.certificate_der().to_vec()],
        Some(REBOUND_AT_CONNECT),
        None,
    )
    .await;
    let engine = f.host.as_ref().unwrap().engine().clone();
    let first = json!({
        "displayName": "Priya",
        "email": "priya@example.test",
        "password": "Priya-Mailbox-Secret-4",
        "imap": { "host": "127.0.0.1", "port": port, "security": "tls" },
        "smtp": { "host": "imap.example.test", "port": 465, "security": "tls" },
        "lookedUp": { "hosts": ["imap.example.test"], "privateHosts": [] },
    });
    let mail = f.mail.clone();
    let running = tokio::spawn(async move { call(&mail, "account_add", first).await });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the first add reached its incoming server");
    assert!(engine.policy().requires_public("imap.example.test"));
    call(&f.mail, "account_add_cancel", json!({}))
        .await
        .unwrap();
    // At once, before the stopped add is waited for.
    let second = json!({
        "displayName": "Priya",
        "email": "priya@example.test",
        "password": "Priya-Mailbox-Secret-4",
        "imap": { "host": "imap.example.test", "port": imap.port(), "security": "tls" },
        "smtp": { "host": "127.0.0.1", "port": 465, "security": "tls" },
        "lookedUp": { "hosts": ["imap.example.test"], "privateHosts": [] },
    });
    let mail = f.mail.clone();
    let second = tokio::spawn(async move { call(&mail, "account_add", second).await });
    let stopped = tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("stopped at once")
        .unwrap()
        .unwrap_err();
    assert_eq!((stopped.code.as_str(), stopped.status), ("conflict", 409));
    let e = tokio::time::timeout(Duration::from_secs(10), second)
        .await
        .expect("the second add finished")
        .unwrap()
        .unwrap_err();
    assert_eq!(
        field(&e),
        ("imap.host".to_owned(), "not_allowed".to_owned())
    );
    assert_eq!(imap.connections(), 0, "nothing was connected to");
    // Both adds over: nothing is held any more.
    assert!(!engine.policy().requires_public("imap.example.test"));
    accepting.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_ends_the_mailcow_layout_step_and_frees_the_check_at_once() {
    // A mail server that accepts the connection and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let reached = Arc::new(tokio::sync::Notify::new());
    let reached_in = reached.clone();
    let accepting = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = silent.accept().await {
            held.push(socket);
            reached_in.notify_one();
        }
    });
    let f = fixture_with(
        NAMES,
        &[],
        Some(&[("mail.example.test", "127.0.0.1")]),
        Some((port, port)),
    )
    .await;
    let mail = f.mail.clone();
    let running = tokio::spawn(async move {
        call(
            &mail,
            "account_detect",
            json!({ "email": "priya@example.test" }),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the Mailcow layout was tried");
    assert_eq!(
        call(&f.mail, "account_add_cancel", json!({}))
            .await
            .unwrap(),
        Value::Null
    );
    let e = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("stopped at once")
        .unwrap()
        .unwrap_err();
    assert_eq!((e.code.as_str(), e.status), ("conflict", 409));
    // The check's place was given back: the next Detect Settings runs.
    let view = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap();
    assert_eq!(view["found"], Value::Null);
    accepting.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_check_and_too_many_lookups_are_told_apart() {
    let f = fixture(NAMES, &[]).await;
    // One at a time: while a lookup runs, another is busy (a moment).
    f.site.hold(true);
    let mail = f.mail.clone();
    let running = tokio::spawn(async move {
        call(
            &mail,
            "account_lookup",
            json!({ "email": "priya@example.test" }),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while f.site.requests() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the site was asked");
    let e = call(
        &f.mail,
        "account_lookup",
        json!({ "email": "priya@example.test" }),
    )
    .await
    .unwrap_err();
    assert_eq!((e.code.as_str(), e.status), ("mail_busy", 429));
    assert!(e.retry_after_seconds.unwrap() < 60);
    call(&f.mail, "account_add_cancel", json!({}))
        .await
        .unwrap();
    let _ = running.await;
    f.site.hold(false);
    // The engine's own limit: minutes, said as such.
    // (The stopped lookup may still be winding down: busy is waited out.)
    let mut limited = None;
    for _ in 0..500 {
        match call(
            &f.mail,
            "account_lookup",
            json!({ "email": "priya@example.test" }),
        )
        .await
        {
            Ok(_) => {}
            Err(e) if e.code.as_str() == "mail_busy" => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => {
                limited = Some(e);
                break;
            }
        }
    }
    let e = limited.expect("the engine limits lookups");
    assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429));
    assert_eq!(e.retry_after_seconds, Some(600));
    assert!(e.message.contains("Too many lookups"), "{}", e.message);
}
