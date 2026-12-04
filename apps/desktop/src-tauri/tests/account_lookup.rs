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
    let site = FakeSettingsSite::start(&["autoconfig.example.test", "example.test"]).await;
    let names: Vec<(&str, IpAddr)> = names.iter().map(|(n, a)| (*n, ip(a))).collect();
    let mut roots = vec![site.certificate_der().to_vec()];
    roots.extend(extra.iter().cloned());
    let hooks = TestHooks::trust_roots(&roots)
        .unwrap()
        .allow_feed_loopback_port(site.port())
        .with_feed_names(&names);
    let dir = test_dir("account-lookup");
    let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let host = engine_host::open_with_hooks(
        paths::prepare(dir.clone()).unwrap(),
        HostSecrets::Other(store),
        HtmlWorker::InProcess,
        hooks,
    )
    .unwrap();
    let mail = MailHost::with_policy(Some(host.engine().clone()), Policy::desktop());
    Fixture {
        site,
        mail,
        host: Some(host),
        dir,
    }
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
    let f = fixture(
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
}
