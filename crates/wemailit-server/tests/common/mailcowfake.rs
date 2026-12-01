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
    /// Aliases listed after the usual one.
    pub extra_aliases: Vec<Value>,
}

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

    /// Changes a mailbox's `active` as an administrator would in Mailcow itself.
    pub fn set_active(&self, address: &str, active: i64) {
        let mut s = self.state.lock().unwrap();
        let m = s.mailboxes.get_mut(address).unwrap();
        m["active"] = json!(active);
        m["active_int"] = json!(active);
    }

    /// Lists another alias after the usual one.
    pub fn add_alias(&self, alias: Value) {
        self.state.lock().unwrap().extra_aliases.push(alias);
    }

    /// A set-up WeMailIt server whose Mail Server is this Mailcow (stated to be
    /// on a private network, so 127.0.0.1 may be contacted), trusting the test
    /// certificate. The First Time Setup key is `common::API_KEY`.
    pub fn server(&self) -> TestServer {
        TestServer::builder()
            .mail(wemailit_server::mail::MailOptions {
                test_hooks: wemailit_core::TestHooks::trust_roots(std::slice::from_ref(&self.cert))
                    .unwrap(),
                ..wemailit_server::mail::MailOptions::default()
            })
            .build()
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
            return reply(403, &json!({ "type": "error", "msg": "api access denied" }));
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
        return reply(200, &write(&mut s, &path, &body));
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
        "/api/v1/get/alias/all" => {
            let mut list = vec![json!({
                "id": 3, "address": "sales@example.com",
                "goto": "dana@example.com,lee.chen@example.com", "active": "1"
            })];
            list.extend(s.extra_aliases.iter().cloned());
            Value::Array(list)
        }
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
            s.mailboxes.get(&a).cloned().unwrap_or_else(|| json!({}))
        }
        _ => return reply(404, &json!({ "type": "error", "msg": "route not found" })),
    };
    reply(200, &answer)
}

/// Applies an `add` or `edit` like Mailcow and answers as it does.
fn write(s: &mut McState, path: &str, body: &Value) -> Value {
    match path {
        "/api/v1/edit/mailbox" => {
            let items: Vec<String> = body["items"].as_array().map_or_else(Vec::new, |a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            });
            for item in &items {
                let Some(m) = s.mailboxes.get_mut(item) else {
                    return json!([{ "type": "danger", "msg": ["access_denied"] }]);
                };
                if let Some(a) = body["attr"].get("active") {
                    let n = a
                        .as_i64()
                        .or_else(|| a.as_str().and_then(|t| t.parse().ok()))
                        .unwrap();
                    m["active"] = json!(n);
                    m["active_int"] = json!(n);
                }
                if let Some(n) = body["attr"].get("name") {
                    m["name"] = n.clone();
                }
            }
            success(&json!(["mailbox_modified", items.join(", ")]))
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
            s.app_passwords.push(json!({
                "id": 8, "name": body["app_name"], "imap_access": 1, "smtp_access": 1,
                "created": "2026-11-30 12:00:00", "active": 1
            }));
            success(&json!(["app_passwd_added", 8]))
        }
        _ => success(&json!(["ok"])),
    }
}
