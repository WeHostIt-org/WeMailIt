//! A fake Mailcow for the Mailcow control tests: an HTTPS server on 127.0.0.1
//! with a test certificate that only the test hooks trust. It answers like
//! Mailcow's API (`/api/v1/get|add|edit/...`), including its awkward parts:
//! a refused change is HTTP 200 with `{"type": "danger"}`, a wrong key is 401,
//! a read-only key is 403 on every `add`/`edit` (and the unknown-category key
//! check is 404 for a read-write key), and it can be slow, oversized or
//! redirect. It records every request (method, path, key and body) so tests can
//! check that nothing was retried and that no `delete` was ever sent.
//!
//! Never a real Mailcow: nothing here leaves the machine.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use serde_json::{json, Value};

use super::TestServer;

/// A read-write key the fake accepts.
pub const RW_KEY: &str = "Mailcow-Rw-Key-Value-5e6f7a";
/// A read-only key the fake accepts.
pub const RO_KEY: &str = "Mailcow-Ro-Key-Value-8b9c0d";
/// A key the fake refuses for the caller's address (`api access denied for ip`).
pub const DENIED_KEY: &str = "Mailcow-Denied-Key-Value-1f2e";
/// Text that stands for a quarantined message's body: must never leave the
/// server's memory.
pub const QUARANTINED_TEXT: &str = "Quarantined-Body-Secret-Text-4471";
/// Stands for a DKIM private key in an answer: must never be kept or shown.
pub const DKIM_PRIVATE: &str = "Dkim-Private-Key-Secret-9q8w";

/// How the next answers misbehave.
#[derive(Debug, Clone, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent test switches, each set by its own test"
)]
pub struct Trouble {
    /// Sleep this long before answering (longer than the client's timeout).
    pub slow: Option<Duration>,
    /// Answer every read with a body larger than the client reads.
    pub oversized: bool,
    /// Answer with a redirect to another host.
    pub redirect: bool,
    /// The next write's answer body (HTTP 200), once.
    pub next_write: Option<Value>,
    /// The next write's HTTP status (with an empty body), once.
    pub next_write_status: Option<u16>,
    /// Refuse every key (as after the key was deleted in Mailcow).
    pub refuse_all: bool,
    /// Apply the next write, then lose its answer (HTTP 502), once.
    pub lose_next_answer: bool,
    /// Answer reads of this path with HTTP 500 (one item of a page failing).
    pub fail_get: Option<String>,
}

/// One request as the fake saw it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub key: String,
    pub body: Value,
}

#[derive(Default)]
pub struct McState {
    pub seen: Vec<Seen>,
    pub trouble: Trouble,
    pub mailboxes: BTreeMap<String, Value>,
    pub app_passwords: Vec<Value>,
    /// The aliases (the usual one first).
    pub aliases: Vec<Value>,
    next_app_password: i64,
    /// The app passwords themselves, by id.
    app_password_secrets: BTreeMap<i64, String>,
    /// Told the mailbox, the password and whether it works now, whenever an app
    /// password changes: how a fake IMAP server learns which passwords work.
    pub on_app_password: Option<OnAppPassword>,
}

type OnAppPassword = Box<dyn Fn(&str, &str, bool) + Send>;

pub struct FakeMailcow {
    pub port: u16,
    pub cert: Vec<u8>,
    pub state: Arc<Mutex<McState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeMailcow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn mailbox(address: &str, name: &str, active: i64) -> Value {
    json!({
        "username": address,
        "name": name,
        "active": active,
        "active_int": active,
        "quota": 5_368_709_120_i64,
        "quota_used": "1288490188",
        "messages": 4120,
        "last_imap_login": 1_799_990_000,
        "attributes": {
            "imap_access": "1", "pop3_access": "0", "smtp_access": "1",
            "sieve_access": "1", "sogo_access": "1", "eas_access": "0", "dav_access": "1"
        },
        "password": "{SSHA256}must-never-be-read"
    })
}

impl FakeMailcow {
    /// `https://127.0.0.1:<port>`.
    pub fn address(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    pub async fn start() -> Self {
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = certified.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()),
        );
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut st = McState::default();
        for (a, n, active) in [
            ("dana@example.com", "Dana Reyes", 1),
            ("lee.chen@example.com", "Lee Chen", 1),
            ("priya.nair@example.com", "Priya Nair", 2),
            ("old.intern@example.com", "Former Intern", 0),
        ] {
            st.mailboxes.insert(a.to_owned(), mailbox(a, n, active));
        }
        st.app_passwords.push(json!({
            "id": 7, "name": "Phone Mail App", "imap_access": 1, "smtp_access": "1",
            "dav_access": 0, "eas_access": 0, "pop3_access": 0, "sieve_access": 0,
            "created": "2026-09-02 10:00:00", "active": "1",
            "password": "{BLF-CRYPT}must-never-be-read"
        }));
        st.next_app_password = 8;
        st.aliases.push(json!({
            "id": 3, "address": "sales@example.com",
            "goto": "dana@example.com,lee.chen@example.com", "active": "1"
        }));
        let state = Arc::new(Mutex::new(st));
        let st = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let st = st.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let service = hyper::service::service_fn(move |req| {
                        let st = st.clone();
                        async move { Ok::<_, std::convert::Infallible>(handle(req, &st).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                        .await;
                });
            }
        });
        Self {
            port,
            cert: cert.to_vec(),
            state,
            task,
        }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }

    pub fn clear_seen(&self) {
        self.state.lock().unwrap().seen.clear();
    }

    pub fn trouble(&self, f: impl FnOnce(&mut Trouble)) {
        f(&mut self.state.lock().unwrap().trouble);
    }

    /// Mailcow's `active` of a mailbox.
    pub fn active(&self, address: &str) -> i64 {
        self.state.lock().unwrap().mailboxes[address]["active"]
            .as_i64()
            .unwrap()
    }

    /// Adds a mailbox as Mailcow lists it (`username` exactly as given).
    pub fn add_mailbox(&self, address: &str, name: &str) {
        self.state
            .lock()
            .unwrap()
            .mailboxes
            .insert(address.to_owned(), mailbox(address, name, 1));
    }

    /// Changes a mailbox's `active` as an administrator would in Mailcow itself.
    pub fn set_active(&self, address: &str, active: i64) {
        let mut s = self.state.lock().unwrap();
        let m = s.mailboxes.get_mut(address).unwrap();
        m["active"] = json!(active);
        m["active_int"] = json!(active);
    }

    /// Lists another alias after the usual one.
    pub fn add_alias(&self, alias: Value) {
        self.state.lock().unwrap().aliases.push(alias);
    }

    /// An alias as Mailcow now has it.
    pub fn alias(&self, id: i64) -> Value {
        self.state
            .lock()
            .unwrap()
            .aliases
            .iter()
            .find(|a| a["id"].as_i64() == Some(id))
            .cloned()
            .unwrap()
    }

    /// A mailbox as Mailcow now has it.
    pub fn mailbox(&self, address: &str) -> Value {
        self.state.lock().unwrap().mailboxes[address].clone()
    }

    /// The app passwords as Mailcow now has them.
    pub fn app_passwords(&self) -> Vec<Value> {
        self.state.lock().unwrap().app_passwords.clone()
    }

    /// A set-up WeMailIt server whose Mail Server is this Mailcow (stated to be
    /// on a private network, so 127.0.0.1 may be contacted), trusting the test
    /// certificate. The First Time Setup key is `common::API_KEY`.
    pub fn server(&self) -> TestServer {
        self.builder().build()
    }

    /// [`Self::server`] with People's Mailcow time limits.
    pub fn server_with_limits(
        &self,
        limits: wemailit_server::mailcow_control::MailcowLimits,
    ) -> TestServer {
        self.builder().mailcow_limits(limits).build()
    }

    /// A server whose mail engine reaches `imap` when it asks this Mailcow's
    /// host for IMAP on 993, and which accepts the app passwords made here.
    pub fn server_with_imap(&self, imap: &Arc<wemailit_core::testing::FakeImap>) -> TestServer {
        self.server_with_imap_and(imap, |o| o)
    }

    /// [`Self::server_with_imap`] with other mail options.
    pub fn server_with_imap_and(
        &self,
        imap: &Arc<wemailit_core::testing::FakeImap>,
        change: impl FnOnce(wemailit_server::mail::MailOptions) -> wemailit_server::mail::MailOptions,
    ) -> TestServer {
        let accounts = imap.clone();
        self.state.lock().unwrap().on_app_password =
            Some(Box::new(move |user, password, works| {
                if works {
                    accounts.add_password(user, password);
                } else {
                    accounts.remove_password(user, password);
                }
            }));
        let roots = [self.cert.clone(), imap.certificate_der().to_vec()];
        let closed = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        TestServer::builder()
            .mail(change(wemailit_server::mail::MailOptions {
                test_hooks: wemailit_core::TestHooks::trust_roots(&roots)
                    .unwrap()
                    .with_sieve_port(closed())
                    .with_dav_port(closed())
                    .with_mailcow_ports(imap.port(), closed()),
                ..wemailit_server::mail::MailOptions::default()
            }))
            .build()
    }

    /// From now on the IMAP server does not learn of app passwords made here.
    pub fn app_passwords_do_not_work(&self) {
        self.state.lock().unwrap().on_app_password = None;
    }

    fn builder(&self) -> super::Builder {
        TestServer::builder().mail(wemailit_server::mail::MailOptions {
            test_hooks: wemailit_core::TestHooks::trust_roots(std::slice::from_ref(&self.cert))
                .unwrap(),
            ..wemailit_server::mail::MailOptions::default()
        })
    }
}

/// Points the server's Mail Server at the fake and states it is on a private
/// network (what an administrator does for a Mailcow on the LAN).
pub fn point_mail_server_at(s: &TestServer, fake: &FakeMailcow, private_network: bool) {
    let host = format!("127.0.0.1:{}", fake.port);
    s.dir.sql(move |c| {
        c.execute(
            "UPDATE mail_server SET mailcow_host = ?1, private_network = ?2 WHERE id = 1",
            wemailit_sql::params![host, private_network],
        )
        .unwrap();
    });
}

fn reply(status: u16, body: &Value) -> hyper::Response<Full<Bytes>> {
    hyper::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(body).unwrap())))
        .unwrap()
}

fn success(msg: &Value) -> Value {
    json!([{ "type": "success", "log": ["mailbox", "edit"], "msg": msg }])
}

#[allow(clippy::too_many_lines)] // one branch per pretend Mailcow route and trouble
async fn handle(
    req: hyper::Request<hyper::body::Incoming>,
    st: &Arc<Mutex<McState>>,
) -> hyper::Response<Full<Bytes>> {
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let key = req
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = req
        .into_body()
        .collect()
        .await
        .map_or_else(|_| Bytes::new(), http_body_util::Collected::to_bytes);
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let trouble = {
        let mut s = st.lock().unwrap();
        s.seen.push(Seen {
            method: method.clone(),
            path: path.clone(),
            key: key.clone(),
            body: body.clone(),
        });
        s.trouble.clone()
    };
    if let Some(d) = trouble.slow {
        tokio::time::sleep(d).await;
    }
    if trouble.redirect {
        return hyper::Response::builder()
            .status(302)
            .header(
                "location",
                "https://elsewhere.example.net/api/v1/get/status/version",
            )
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    // Mailcow's key checks come first.
    if key == DENIED_KEY {
        return reply(
            401,
            &json!({ "type": "error", "msg": "api access denied for ip 127.0.0.1" }),
        );
    }
    let common_key = super::API_KEY;
    if trouble.refuse_all || (key != RW_KEY && key != RO_KEY && key != common_key) {
        return reply(
            401,
            &json!({ "type": "error", "msg": "authentication failed" }),
        );
    }
    if method == "POST" {
        if key == RO_KEY {
            return reply(
                403,
                &json!({ "type": "error", "msg": "API read/write access denied" }),
            );
        }
        if path == "/api/v1/edit/wemailit-key-check" {
            return reply(404, &json!({ "type": "error", "msg": "route not found" }));
        }
        let mut s = st.lock().unwrap();
        if let Some(status) = s.trouble.next_write_status.take() {
            return hyper::Response::builder()
                .status(status)
                .body(Full::new(Bytes::new()))
                .unwrap();
        }
        if let Some(answer) = s.trouble.next_write.take() {
            return reply(200, &answer);
        }
        let answer = write(&mut s, &path, &body);
        if std::mem::take(&mut s.trouble.lose_next_answer) {
            // Made, but the answer never arrives whole.
            return hyper::Response::builder()
                .status(502)
                .body(Full::new(Bytes::new()))
                .unwrap();
        }
        return reply(200, &answer);
    }
    if trouble.fail_get.as_deref() == Some(path.as_str()) {
        return reply(500, &json!({ "type": "error", "msg": "internal error" }));
    }
    if trouble.oversized {
        let big = "x".repeat(9 * 1024 * 1024);
        return reply(200, &json!([{ "username": big }]));
    }
    let s = st.lock().unwrap();
    let answer = match path.as_str() {
        "/api/v1/get/status/version" => json!({ "version": "2026-10" }),
        "/api/v1/get/domain/all" => json!([{
            "domain_name": "example.com", "active": "1", "mboxes_in_domain": 4,
            "max_num_mboxes_for_domain": 50, "aliases_in_domain": 1,
            "max_num_aliases_for_domain": 400, "bytes_total": "4294967296",
            "quota_used_in_domain": "21474836480", "max_quota_for_domain": "107374182400",
            "def_quota_for_mbox": "5368709120"
        }]),
        "/api/v1/get/alias-domain/all" => json!({}),
        "/api/v1/get/mailbox/all" => Value::Array(s.mailboxes.values().cloned().collect()),
        "/api/v1/get/alias/all" => Value::Array(s.aliases.clone()),
        "/api/v1/get/quarantine/all" => json!([{
            "id": 11, "sender": "billing@paypa1-support.example", "rcpt": "lee.chen@example.com",
            "subject": "Your account is on hold", "score": "18.4", "action": "reject",
            "virus_flag": "0", "created": 1_799_996_400
        }]),
        "/api/v1/get/quarantine/11" => json!({
            "id": 11,
            "msg": format!("Subject: Your account is on hold\r\n\r\n{QUARANTINED_TEXT}"),
            "symbols": "{\"PHISHING\":{\"score\":9.5},\"BAD_REP\":{\"score\":4}}"
        }),
        "/api/v1/get/mailq/all" => json!([{
            "queue_id": "4ABC12", "queue_name": "deferred", "arrival_time": 1_799_990_000,
            "message_size": 86000, "sender": "lee.chen@example.com",
            "recipients": ["buyer@slow-host.example (connection timed out)"]
        }]),
        "/api/v1/get/dkim/example.com" => json!({
            "length": "2048", "dkim_selector": "dkim", "pubkey": "MIIB...",
            "privkey": DKIM_PRIVATE
        }),
        p if p.starts_with("/api/v1/get/logs/") => json!([{
            "time": "1799999000", "priority": "info", "program": "postfix/smtpd",
            "message": "connect from mx.partner-firm.example"
        }]),
        p if p.starts_with("/api/v1/get/app-passwd/all/") => Value::Array(s.app_passwords.clone()),
        p if p.starts_with("/api/v1/get/mailbox/") => {
            let a = p
                .trim_start_matches("/api/v1/get/mailbox/")
                .replace("%40", "@");
            // Mailcow finds a mailbox without regard to case.
            s.mailboxes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&a))
                .map_or_else(|| json!({}), |(_, v)| v.clone())
        }
        _ => return reply(404, &json!({ "type": "error", "msg": "route not found" })),
    };
    reply(200, &answer)
}

/// `edit/mailbox`: state, name, quota (MiB in, bytes kept) and access settings.
fn edit_mailbox(s: &mut McState, body: &Value) -> Value {
    let items: Vec<String> = body["items"].as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    });
    for item in &items {
        // Mailcow finds a mailbox without regard to case.
        let key = s
            .mailboxes
            .keys()
            .find(|k| k.eq_ignore_ascii_case(item))
            .cloned();
        let Some(m) = key.and_then(|k| s.mailboxes.get_mut(&k)) else {
            return json!([{ "type": "danger", "msg": ["access_denied"] }]);
        };
        if let Some(n) = body["attr"].get("active").and_then(num) {
            m["active"] = json!(n);
            m["active_int"] = json!(n);
        }
        if let Some(n) = body["attr"].get("name") {
            m["name"] = n.clone();
        }
        if let Some(q) = body["attr"].get("quota").and_then(num) {
            m["quota"] = json!(q * 1024 * 1024);
        }
        for k in [
            "imap_access",
            "pop3_access",
            "smtp_access",
            "sieve_access",
            "sogo_access",
            "eas_access",
            "dav_access",
        ] {
            if let Some(v) = body["attr"].get(k).and_then(num) {
                m["attributes"][k] = json!(v.to_string());
            }
        }
    }
    success(&json!(["mailbox_modified", items.join(", ")]))
}

/// Applies an `add` or `edit` like Mailcow and answers as it does.
fn write(s: &mut McState, path: &str, body: &Value) -> Value {
    match path {
        "/api/v1/edit/mailbox" => edit_mailbox(s, body),
        "/api/v1/add/alias" => {
            let id = 100 + i64::try_from(s.aliases.len()).unwrap();
            let goto = alias_goto(body, None);
            s.aliases.push(json!({
                "id": id, "address": body["address"], "goto": goto, "active": "1"
            }));
            success(&json!(["alias_added", body["address"]]))
        }
        "/api/v1/edit/alias" => {
            let ids: Vec<i64> = body["items"]
                .as_array()
                .map_or_else(Vec::new, |a| a.iter().filter_map(num).collect());
            for id in &ids {
                let Some(a) = s.aliases.iter_mut().find(|a| num(&a["id"]) == Some(*id)) else {
                    return json!([{ "type": "danger", "msg": ["access_denied"] }]);
                };
                // Like Mailcow: a goto_* flag wins over typed targets; with
                // neither, the targets stay.
                let now = a["goto"].as_str().map(str::to_owned);
                a["goto"] = json!(alias_goto(&body["attr"], now));
                if let Some(on) = body["attr"].get("active").and_then(num) {
                    a["active"] = json!(on.to_string());
                }
            }
            success(&json!(["alias_modified", ids]))
        }
        "/api/v1/edit/app-passwd" => {
            let ids: Vec<i64> = body["items"]
                .as_array()
                .map_or_else(Vec::new, |a| a.iter().filter_map(num).collect());
            let attr = &body["attr"];
            for id in &ids {
                let Some(i) = s
                    .app_passwords
                    .iter()
                    .position(|p| num(&p["id"]) == Some(*id))
                else {
                    return json!([{ "type": "danger", "msg": ["access_denied"] }]);
                };
                if attr.get("username").and_then(Value::as_str).is_none() {
                    // Mailcow moves an app password edited without its mailbox.
                    s.app_passwords.remove(i);
                    continue;
                }
                let p = &mut s.app_passwords[i];
                if let Some(n) = attr.get("app_name") {
                    p["name"] = n.clone();
                }
                if let Some(list) = attr.get("protocols").and_then(Value::as_array) {
                    for k in APP_PROTOCOLS {
                        p[k] = json!(i64::from(list.iter().any(|v| v.as_str() == Some(k))));
                    }
                }
                if let Some(on) = attr.get("active").and_then(num) {
                    p["active"] = json!(on.to_string());
                    if let (0, Some(tell), Some(secret)) =
                        (on, &s.on_app_password, s.app_password_secrets.get(id))
                    {
                        tell(attr["username"].as_str().unwrap_or_default(), secret, false);
                    }
                }
            }
            success(&json!(["app_passwd_modified", ids]))
        }
        "/api/v1/add/mailbox" => {
            let local = body["local_part"].as_str().unwrap_or_default();
            let domain = body["domain"].as_str().unwrap_or_default();
            let address = format!("{local}@{domain}");
            if s.mailboxes.contains_key(&address) {
                return json!([{ "type": "danger", "msg": ["object_exists", address] }]);
            }
            let active = body["active"].as_i64().unwrap_or(1);
            let name = body["name"].as_str().unwrap_or_default().to_owned();
            s.mailboxes
                .insert(address.clone(), mailbox(&address, &name, active));
            success(&json!(["mailbox_added", address]))
        }
        "/api/v1/add/app-passwd" => {
            let id = s.next_app_password;
            s.next_app_password += 1;
            let mut p = json!({
                "id": id, "name": body["app_name"],
                "created": "2026-11-30 12:00:00", "active": body["active"].clone()
            });
            let list = body["protocols"].as_array().cloned().unwrap_or_default();
            for k in APP_PROTOCOLS {
                p[k] = json!(i64::from(list.iter().any(|v| v.as_str() == Some(k))));
            }
            s.app_passwords.push(p);
            let secret = body["app_passwd"].as_str().unwrap_or_default();
            s.app_password_secrets.insert(id, secret.to_owned());
            if let Some(tell) = &s.on_app_password {
                tell(body["username"].as_str().unwrap_or_default(), secret, true);
            }
            success(&json!(["app_passwd_added", id]))
        }
        _ => success(&json!(["ok"])),
    }
}

const APP_PROTOCOLS: [&str; 6] = [
    "imap_access",
    "smtp_access",
    "dav_access",
    "eas_access",
    "pop3_access",
    "sieve_access",
];

/// A number Mailcow may send as a number or a string.
fn num(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|t| t.parse().ok()))
}

/// An alias's `goto` after an add or edit: a `goto_*` flag wins, then typed
/// targets, then what it had.
fn alias_goto(attr: &Value, now: Option<String>) -> String {
    for (flag, target) in [
        ("goto_null", "null@localhost"),
        ("goto_spam", "spam@localhost"),
        ("goto_ham", "ham@localhost"),
    ] {
        if attr.get(flag).and_then(num) == Some(1) {
            return target.to_owned();
        }
    }
    match attr.get("goto").and_then(Value::as_str) {
        Some(g) if !g.is_empty() => g.to_owned(),
        _ => now.unwrap_or_default(),
    }
}
