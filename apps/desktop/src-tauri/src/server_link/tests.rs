//! The link to a WeMailIt server against a small fake server inside the test
//! (plain HTTP on 127.0.0.1, which only debug builds allow): never a real
//! server. The device token lives in [`MemoryDeviceTokenStore`], the clocks
//! are [`TestClock`]s, the browser is a stand-in that records what it was
//! asked to open.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wemailit_core::link_http::LinkHttp;
use wemailit_core::{ConnectPolicy, HtmlWorker, MemorySecretStore};

use super::clock::{Clock, TestClock};
use super::saved::{self, LINK_FILE};
use super::{Browser, CheckIn, DeviceInfo, LinkConfig, LinkHost, WaitOutcome};
use crate::commands::{accounts, attachments, link, mail, MailHost};
use crate::engine_host::{self, EngineHost, HostSecrets};
use crate::secrets::{DeviceTokenStore, MemoryDeviceTokenStore};

const START: i64 = 1_800_000_000;
const DAY: u64 = 24 * 3600;
const DAY_I64: i64 = 24 * 3600;

// ---------------------------------------------------------------------------
// The fake server
// ---------------------------------------------------------------------------

/// One request the fake server saw.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    authorization: Option<String>,
    body: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestState {
    Waiting,
    Approved,
    Denied,
    Collected,
}

#[derive(Debug, Clone)]
struct FakeRequest {
    poll_token: String,
    state: RequestState,
    /// Sign In Again: the device whose token is replaced.
    device: Option<String>,
}

#[derive(Debug, Clone)]
struct FakeDevice {
    id: String,
    /// `active`, `locked:<reason>` or `unlinked`.
    verdict: String,
}

#[derive(Debug, Default)]
struct FakeState {
    seen: Vec<Seen>,
    requests: HashMap<String, FakeRequest>,
    /// Token to device.
    devices: HashMap<String, FakeDevice>,
    next: u32,
    /// Answer every check-in with this status (and `Retry-After: 7`).
    check_in_status: Option<u16>,
    /// Answer the next link request with this status.
    create_status: Option<u16>,
}

#[derive(Debug, Clone)]
struct Fake {
    state: Arc<Mutex<FakeState>>,
    url: String,
}

fn reply(status: u16, body: &Value) -> (u16, Vec<(String, String)>, String) {
    (status, Vec::new(), body.to_string())
}

impl Fake {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeState::default()));
        let shared = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let state = shared.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.split("\r\n");
                    let first = lines.next().unwrap_or_default().to_owned();
                    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                    let mut length = 0usize;
                    let mut authorization = None;
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            match k.trim().to_ascii_lowercase().as_str() {
                                "content-length" => length = v.trim().parse().unwrap_or(0),
                                "authorization" => authorization = Some(v.trim().to_owned()),
                                _ => {}
                            }
                        }
                    }
                    while buf.len() < head_end + length {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body: Value =
                        serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                    let (status, headers, text) = {
                        let mut s = state.lock().unwrap();
                        s.seen.push(Seen {
                            path: path.clone(),
                            authorization: authorization.clone(),
                            body: body.clone(),
                        });
                        answer(&mut s, &path, authorization.as_deref(), &body)
                    };
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        text.len()
                    );
                    for (k, v) in headers {
                        let _ = write!(out, "{k}: {v}\r\n");
                    }
                    out.push_str("\r\n");
                    out.push_str(&text);
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            state,
            url: format!("http://127.0.0.1:{port}"),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap()
    }

    fn seen(&self, path_part: &str) -> Vec<Seen> {
        self.lock()
            .seen
            .iter()
            .filter(|s| s.path.contains(path_part))
            .cloned()
            .collect()
    }

    /// The person approves every waiting request in the browser.
    fn approve(&self) {
        for r in self.lock().requests.values_mut() {
            if r.state == RequestState::Waiting {
                r.state = RequestState::Approved;
            }
        }
    }

    fn deny(&self) {
        for r in self.lock().requests.values_mut() {
            if r.state == RequestState::Waiting {
                r.state = RequestState::Denied;
            }
        }
    }

    /// Every device gets `verdict`.
    fn set_verdict(&self, verdict: &str) {
        for d in self.lock().devices.values_mut() {
            d.verdict = verdict.to_owned();
        }
    }

    /// The server forgets every token (its data was reset).
    fn forget_tokens(&self) {
        self.lock().devices.clear();
    }

    fn tokens(&self) -> Vec<String> {
        self.lock().devices.keys().cloned().collect()
    }
}

fn created(s: &mut FakeState, device: Option<String>) -> (u16, Vec<(String, String)>, String) {
    s.next += 1;
    let id = format!("req{}", s.next);
    let poll_token = format!("poll-secret-{}", s.next);
    let code = format!("K7F-2{:02}", s.next);
    s.requests.insert(
        id.clone(),
        FakeRequest {
            poll_token: poll_token.clone(),
            state: RequestState::Waiting,
            device,
        },
    );
    reply(
        201,
        &json!({
            "requestId": id,
            "pollToken": poll_token,
            "code": code,
            "expiresAt": START + 600,
            "linkPath": format!("/link-device?request={id}"),
            "pollSeconds": 3,
        }),
    )
}

#[allow(clippy::too_many_lines)] // One arm per route of the contract.
fn answer(
    s: &mut FakeState,
    path: &str,
    authorization: Option<&str>,
    body: &Value,
) -> (u16, Vec<(String, String)>, String) {
    let device = authorization
        .and_then(|a| a.strip_prefix("Bearer "))
        .and_then(|t| s.devices.get(t).cloned());
    match path {
        "/api/v1/device-links" => {
            if let Some(status) = s.create_status.take() {
                return (
                    status,
                    vec![("Retry-After".into(), "9".into())],
                    json!({"code": "rate_limited", "message": "x"}).to_string(),
                );
            }
            created(s, None)
        }
        "/api/v1/device/sign-in-requests" => {
            let Some(d) = device else {
                return reply(401, &json!({"code": "unauthenticated", "message": "x"}));
            };
            if d.verdict != "locked:sign_in_required" {
                return reply(409, &json!({"code": "conflict", "message": "x"}));
            }
            created(s, Some(d.id))
        }
        "/api/v1/device/check-in" => {
            if let Some(status) = s.check_in_status {
                return (
                    status,
                    vec![("Retry-After".into(), "7".into())],
                    json!({"code": "x", "message": "x"}).to_string(),
                );
            }
            let Some(d) = device else {
                return reply(401, &json!({"code": "unauthenticated", "message": "x"}));
            };
            let (status, reason) = match d.verdict.split_once(':') {
                Some((status, reason)) => (status.to_owned(), Some(reason.to_owned())),
                None => (d.verdict.clone(), None),
            };
            let mut out = json!({
                "status": status,
                "deviceId": d.id,
                "serverTime": START + 5,
                "checkInSeconds": 300,
                "offlineLimitSeconds": 7 * DAY,
                "offlineWarningSeconds": 3 * DAY,
            });
            if status != "unlinked" {
                out["person"] = json!({"name": "Priya Natarajan", "email": "priya@example.com"});
            }
            if let Some(reason) = reason {
                out["reason"] = json!(reason);
                out["administratorContact"] = json!("dana.reyes@example.com");
            }
            reply(200, &out)
        }
        p if p.starts_with("/api/v1/device-links/") && p.ends_with("/poll") => {
            let id = p
                .trim_start_matches("/api/v1/device-links/")
                .trim_end_matches("/poll")
                .to_owned();
            let presented = body["pollToken"].as_str().unwrap_or_default().to_owned();
            let Some(r) = s.requests.get(&id).cloned() else {
                return reply(404, &json!({"code": "not_found", "message": "x"}));
            };
            if r.poll_token != presented {
                return reply(404, &json!({"code": "not_found", "message": "x"}));
            }
            let base = json!({"checkInSeconds": 300, "offlineLimitSeconds": 7 * DAY});
            let with = |status: &str| {
                let mut v = base.clone();
                v["status"] = json!(status);
                v
            };
            match r.state {
                RequestState::Waiting => reply(200, &with("waiting")),
                RequestState::Denied => reply(200, &with("denied")),
                RequestState::Collected => reply(200, &with("expired")),
                RequestState::Approved => {
                    s.next += 1;
                    let token = format!("device-token-{}-{}", s.next, "x".repeat(40));
                    let device_id = match &r.device {
                        Some(device_id) => {
                            s.devices.retain(|_, d| &d.id != device_id);
                            device_id.clone()
                        }
                        None => format!("dev{}", s.next),
                    };
                    s.devices.insert(
                        token.clone(),
                        FakeDevice {
                            id: device_id.clone(),
                            verdict: "active".into(),
                        },
                    );
                    s.requests.get_mut(&id).unwrap().state = RequestState::Collected;
                    let mut v = with("linked");
                    v["deviceToken"] = json!(token);
                    v["deviceId"] = json!(device_id);
                    v["person"] = json!({"name": "Priya Natarajan", "email": "priya@example.com"});
                    reply(200, &v)
                }
            }
        }
        _ => reply(404, &json!({"code": "not_found", "message": "x"})),
    }
}

// ---------------------------------------------------------------------------
// The app around it
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct FakeBrowser {
    opened: Mutex<Vec<String>>,
}

impl Browser for FakeBrowser {
    fn open(&self, url: &Url) -> bool {
        self.opened.lock().unwrap().push(url.to_string());
        true
    }
}

fn test_dir(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    base.join(format!("link-{name}-{}-{n}", std::process::id()))
}

struct App {
    host: LinkHost,
    mail: MailHost,
    tokens: Arc<MemoryDeviceTokenStore>,
    clock: Arc<TestClock>,
    browser: Arc<FakeBrowser>,
    dir: PathBuf,
    engine: Option<EngineHost>,
}

impl Drop for App {
    fn drop(&mut self) {
        drop(self.engine.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl App {
    /// A desktop app with a real (empty) mail engine on a temporary folder.
    fn new(name: &str) -> Self {
        let dir = test_dir(name);
        let engine = engine_host::open(
            crate::paths::prepare(dir.clone()).unwrap(),
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap();
        let mail = MailHost::new(Some(engine.engine().clone()));
        let tokens = Arc::new(MemoryDeviceTokenStore::default());
        let clock = Arc::new(TestClock::new(START));
        let browser = Arc::new(FakeBrowser::default());
        let host = Self::open_host(&dir, &mail, &tokens, &clock, &browser);
        Self {
            host,
            mail,
            tokens,
            clock,
            browser,
            dir,
            engine: Some(engine),
        }
    }

    fn open_host(
        dir: &std::path::Path,
        mail: &MailHost,
        tokens: &Arc<MemoryDeviceTokenStore>,
        clock: &Arc<TestClock>,
        browser: &Arc<FakeBrowser>,
    ) -> LinkHost {
        LinkHost::open(LinkConfig {
            http: LinkHttp::new(ConnectPolicy::desktop()).allow_plain_loopback(),
            tokens: Some(tokens.clone() as Arc<dyn DeviceTokenStore>),
            file: Some(dir.join(LINK_FILE)),
            clock: clock.clone(),
            mail: mail.clone(),
            browser: browser.clone(),
            device: DeviceInfo::new("PRIYA-DESK", "Windows", "0.9.0"),
            poll_unit: Duration::from_millis(5),
        })
    }

    /// The app is closed and opened again: a new process (its monotonic
    /// clock starts again), the same files and secret store.
    fn restart(&mut self) {
        let clock = Arc::new(TestClock::new(self.clock.wall()));
        self.clock = clock;
        self.mail.set_locked(false);
        self.host = Self::open_host(
            &self.dir,
            &self.mail,
            &self.tokens,
            &self.clock,
            &self.browser,
        );
    }

    async fn call(
        &self,
        name: &str,
        args: Value,
    ) -> Result<Value, crate::commands::error::CommandError> {
        link::dispatch(&self.host, name, args).await
    }

    async fn state(&self) -> Value {
        self.call("link_state", json!({})).await.unwrap()
    }

    /// Links to `fake`, approving in the "browser".
    async fn link(&self, fake: &Fake) {
        let pending = self
            .call("link_start", json!({ "serverAddress": fake.url }))
            .await
            .unwrap();
        assert_eq!(pending["kind"], "link");
        let waiter = {
            let app = self.host.clone();
            tokio::spawn(async move { link::dispatch(&app, "link_wait", json!({})).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        fake.approve();
        let done = waiter.await.unwrap().unwrap();
        assert_eq!(done["outcome"], "linked", "{done}");
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.dir.join(LINK_FILE)).unwrap_or_default()
    }

    fn stored_token(&self) -> Option<String> {
        self.tokens
            .device_token()
            .unwrap()
            .map(|t| t.token.expose().to_owned())
    }
}

// ---------------------------------------------------------------------------
// Linking
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_whole_link_flow_keeps_the_token_only_in_the_secret_store() {
    let fake = Fake::start().await;
    let app = App::new("flow");
    assert_eq!(app.state().await["state"], "standalone");

    // The address is shown back exactly as it will be used.
    let checked = app
        .call(
            "link_check_address",
            json!({ "serverAddress": format!("{}/", fake.url) }),
        )
        .await
        .unwrap();
    assert_eq!(checked["serverAddress"], fake.url);

    let pending = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    // The code is shown; the poll token is not handed to the page.
    assert_eq!(pending["code"], "K7F-201");
    assert!(!pending.to_string().contains("poll-secret"), "{pending}");
    // The browser opened the server's own page.
    let opened = app.browser.opened.lock().unwrap().clone();
    assert_eq!(opened, [format!("{}/link-device?request=req1", fake.url)]);
    // The request told the server about this computer only.
    let ask = &fake.seen("/device-links")[0];
    assert_eq!(
        ask.body,
        json!({"deviceName": "PRIYA-DESK", "platform": "Windows", "appVersion": "0.9.0"})
    );
    assert!(ask.authorization.is_none());

    // Waiting: polls with the poll token until the person approves.
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { link::dispatch(&host, "link_wait", json!({})).await })
    };
    // At least two polls (waited for up to 5 s: the machine may be busy).
    for _ in 0..500 {
        if fake.seen("/poll").len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fake.seen("/poll").len() >= 2, "polled while waiting");
    assert!(fake
        .seen("/poll")
        .iter()
        .all(|s| s.body == json!({"pollToken": "poll-secret-1"})));
    fake.approve();
    let done = waiter.await.unwrap().unwrap();
    assert_eq!(done["outcome"], "linked");
    let state = &done["state"];
    assert_eq!(state["state"], "linked");
    assert_eq!(state["server"], fake.url);
    assert_eq!(state["person"]["email"], "priya@example.com");

    // The token: in the secret store, and nowhere else.
    let token = app.stored_token().expect("stored");
    assert_eq!(fake.tokens(), std::slice::from_ref(&token));
    let file = app.file();
    assert!(file.contains(&fake.url), "{file}");
    assert!(!file.contains(&token), "the token is in server-link.json");
    assert!(!file.contains("poll-secret"), "{file}");
    for view in [app.state().await, done.clone()] {
        assert!(!view.to_string().contains(&token), "{view}");
    }
    // Nothing else in the data folder holds it either.
    for entry in std::fs::read_dir(&app.dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            // The instance lock is held by the engine and cannot be read;
            // nothing is ever written to it but the lock.
            let Ok(bytes) = std::fs::read(&path) else {
                assert_eq!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("lock"),
                    "{} cannot be read",
                    path.display()
                );
                continue;
            };
            assert!(
                !bytes.windows(token.len()).any(|w| w == token.as_bytes()),
                "{} holds the token",
                path.display()
            );
        }
    }

    // It checked in at once, with the token and a count of mail accounts.
    let check = fake.seen("/check-in");
    assert_eq!(check.len(), 1);
    assert_eq!(
        check[0].authorization.as_deref(),
        Some(format!("Bearer {token}").as_str())
    );
    assert_eq!(
        check[0].body,
        json!({"deviceName": "PRIYA-DESK", "platform": "Windows", "appVersion": "0.9.0", "mailAccounts": 0})
    );

    // Linked: no second link, no unlink.
    let again = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(again.status, 409);
    assert!(again.message.contains("Only your administrator can unlink"));
}

#[tokio::test]
async fn denied_and_expired_requests_link_nothing() {
    let fake = Fake::start().await;
    let app = App::new("denied");
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    fake.deny();
    assert_eq!(waiter.await.unwrap().unwrap(), WaitOutcome::Denied);
    assert_eq!(app.state().await["state"], "standalone");
    assert!(app.stored_token().is_none());

    // Expired on the server (already collected reads the same).
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    for r in fake.lock().requests.values_mut() {
        r.state = RequestState::Collected;
    }
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Expired);
    assert_eq!(app.state().await["state"], "standalone");

    // A request the server does not know (a wrong poll token reads the same).
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    fake.lock().requests.clear();
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Expired);

    // Too late by this computer's clock: given up without the server.
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    app.clock.pass(16 * 60);
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Expired);

    // Cancelled in the app.
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    app.call("link_cancel", json!({})).await.unwrap();
    assert_eq!(waiter.await.unwrap().unwrap(), WaitOutcome::Cancelled);
    assert!(app.state().await["pending"].is_null());
    assert!(app.stored_token().is_none());
    assert_eq!(fake.tokens(), Vec::<String>::new());
}

#[tokio::test]
async fn wrong_addresses_and_server_refusals_are_explained() {
    let fake = Fake::start().await;
    let app = App::new("addresses");
    for bad in [
        "",
        "https://user:pw@webmail.example.com",
        "ftp://webmail.example.com",
        "https://webmail.example.com/path",
        "http://webmail.example.com",
    ] {
        let err = app
            .call("link_start", json!({ "serverAddress": bad }))
            .await
            .unwrap_err();
        assert_eq!(err.status, 422, "{bad}");
        assert_eq!(err.fields.as_ref().unwrap()[0].field, "serverAddress");
    }
    // Unknown fields are refused.
    let err = app
        .call(
            "link_start",
            json!({ "serverAddress": fake.url, "token": "x" }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 400);
    // The server's rate limit.
    fake.lock().create_status = Some(429);
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 429);
    assert_eq!(err.retry_after_seconds, Some(9));
    // Nobody there.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        format!("http://127.0.0.1:{port}")
    };
    let err = app
        .call("link_start", json!({ "serverAddress": closed }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 502);
    assert_eq!(err.code.as_str(), "server_unreachable");
    assert!(app.browser.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_token_that_cannot_be_stored_links_nothing() {
    let fake = Fake::start().await;
    let app = App::new("store-fails");
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    app.tokens
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fake.approve();
    let err = app.host.wait().await.unwrap_err();
    assert_eq!(err.status, 500);
    assert_eq!(app.state().await["state"], "standalone");
    assert!(!app.file().contains("device-token"));
}

// ---------------------------------------------------------------------------
// Check-in and the lock
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_check_in_answer_drives_the_state() {
    let fake = Fake::start().await;
    let app = App::new("verdicts");
    app.link(&fake).await;
    assert!(!app.mail.is_locked());

    for (verdict, reason) in [
        ("locked:administrator", "administrator"),
        ("locked:person_blocked", "person_blocked"),
        ("locked:sign_in_required", "sign_in_required"),
    ] {
        fake.set_verdict(verdict);
        assert_eq!(app.host.check_in().await, CheckIn::Reached);
        let state = app.state().await;
        assert_eq!(state["state"], "locked", "{verdict}");
        assert_eq!(state["lock"]["reason"], reason);
        assert_eq!(
            state["lock"]["administratorContact"],
            "dana.reyes@example.com"
        );
        assert!(app.mail.is_locked());
    }
    fake.set_verdict("active");
    let state = app.call("link_check_now", json!({})).await.unwrap();
    assert_eq!(state["state"], "linked");
    assert!(state["lock"].is_null());
    assert!(!app.mail.is_locked());

    // A lock survives a restart before any check-in.
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    let mut app = app;
    app.restart();
    assert!(app.mail.is_locked(), "locked from the first moment");
    assert_eq!(app.state().await["lock"]["reason"], "administrator");
}

#[tokio::test]
async fn every_mail_contacts_calendar_and_account_command_is_refused_while_locked() {
    let fake = Fake::start().await;
    let app = App::new("refused");
    app.link(&fake).await;
    // Unlocked: the commands answer.
    assert!(mail::dispatch(&app.mail, "mail_accounts", json!({}))
        .await
        .is_ok());

    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    let all = mail::MAIL_COMMANDS
        .iter()
        .chain(accounts::ACCOUNT_COMMANDS)
        .chain(attachments::ATTACHMENT_COMMANDS);
    for name in all {
        let result = if accounts::ACCOUNT_COMMANDS.contains(name) {
            accounts::dispatch(&app.mail, name, json!({})).await
        } else if attachments::ATTACHMENT_COMMANDS.contains(name) {
            attachments::dispatch(&app.mail, name, json!({})).await
        } else {
            mail::dispatch(&app.mail, name, json!({})).await
        };
        let err = result.expect_err(name);
        assert_eq!(err.status, 403, "{name}");
        assert_eq!(err.code.as_str(), "forbidden", "{name}");
    }
    // The mail frame too.
    let res = crate::mail_frame::answer(
        Some(&app.mail),
        "http://tauri.localhost",
        &tauri::http::Method::GET,
        &"http://wemailit-mail.localhost/7".parse().unwrap(),
    )
    .await;
    assert_eq!(res.status(), 403);
    // The account count for the check-in is still read (a count only).
    assert_eq!(app.mail.account_count().await, Some(0));
    // The link commands still answer: they are the way out.
    assert!(app.call("link_state", json!({})).await.is_ok());

    fake.set_verdict("active");
    app.host.check_in().await;
    assert!(mail::dispatch(&app.mail, "mail_accounts", json!({}))
        .await
        .is_ok());
}

#[tokio::test]
async fn a_server_that_forgot_the_token_locks_at_once_and_linking_again_unlocks() {
    let fake = Fake::start().await;
    let app = App::new("forgotten");
    app.link(&fake).await;
    let old = app.stored_token().unwrap();
    fake.forget_tokens();
    assert_eq!(app.host.check_in().await, CheckIn::Forgotten);
    let state = app.state().await;
    assert_eq!(state["state"], "locked");
    assert_eq!(state["lock"]["reason"], "unknown_to_server");
    assert!(app.mail.is_locked());
    // Sign In Again cannot help.
    let err = app.call("link_sign_in_again", json!({})).await.unwrap_err();
    assert_eq!(err.status, 409);
    // Linking again works only to the same server.
    let err = app
        .call(
            "link_start",
            json!({ "serverAddress": "https://other.example.com" }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    app.link(&fake).await;
    let new = app.stored_token().unwrap();
    assert_ne!(old, new);
    assert_eq!(app.state().await["state"], "linked");
    assert!(!app.mail.is_locked());
}

#[tokio::test]
async fn rate_limits_and_server_errors_do_not_count_as_reaching_the_server() {
    let fake = Fake::start().await;
    let app = App::new("not-reached");
    app.link(&fake).await;
    app.clock.pass(2 * DAY);
    fake.lock().check_in_status = Some(429);
    assert_eq!(app.host.check_in().await, CheckIn::RateLimited(7));
    fake.lock().check_in_status = Some(503);
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["unreachable"], true);
    // Still counting: 2 days so far, then 5 more cross the warning time.
    app.clock.pass(3 * DAY);
    let state = app.state().await;
    assert_eq!(state["offline"]["secondsLeft"], 2 * DAY);
    fake.lock().check_in_status = None;
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let state = app.state().await;
    assert!(state["offline"].is_null());
    assert_eq!(state["unreachable"], false);
}

// ---------------------------------------------------------------------------
// Offline, and the clock
// ---------------------------------------------------------------------------

#[tokio::test]
async fn offline_warning_then_lock_until_a_check_in_succeeds() {
    let fake = Fake::start().await;
    let app = App::new("offline");
    app.link(&fake).await;
    fake.lock().check_in_status = Some(503);

    app.clock.pass(4 * DAY - 60);
    assert!(app.state().await["offline"].is_null(), "no countdown yet");
    app.clock.pass(60);
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["offline"]["secondsLeft"], 3 * DAY);
    assert_eq!(state["offline"]["limitSeconds"], 7 * DAY);
    assert!(!app.mail.is_locked());

    app.clock.pass(3 * DAY - 1);
    assert_eq!(app.state().await["offline"]["secondsLeft"], 1);
    app.clock.pass(1);
    let state = app.state().await;
    assert_eq!(state["state"], "locked");
    assert_eq!(state["lock"]["reason"], "offline");
    assert!(state["lock"]["administratorContact"].is_null());
    // The offline lock screen names the limit the server set.
    assert_eq!(state["offline"]["secondsLeft"], 0);
    assert_eq!(state["offline"]["limitSeconds"], 7 * DAY);
    assert!(app.mail.is_locked());
    assert!(mail::dispatch(&app.mail, "mail_accounts", json!({}))
        .await
        .is_err());

    // Try Again while the server is still unreachable: still locked.
    let state = app.call("link_check_now", json!({})).await.unwrap();
    assert_eq!(state["state"], "locked");
    // The server answers again: unlocked.
    fake.lock().check_in_status = None;
    let state = app.call("link_check_now", json!({})).await.unwrap();
    assert_eq!(state["state"], "linked");
    assert!(!app.mail.is_locked());
}

#[tokio::test]
async fn setting_the_clock_back_never_unlocks() {
    let fake = Fake::start().await;
    let mut app = App::new("clock-back");
    app.link(&fake).await;
    fake.lock().check_in_status = Some(503);
    app.clock.pass(7 * DAY);
    assert_eq!(app.state().await["state"], "locked");

    // The date set back 10 days while the app runs.
    app.clock.set_wall(START - 10 * DAY_I64);
    app.clock.pass(60);
    assert_eq!(app.state().await["state"], "locked");

    // ... and while it is closed: the closed time is not counted, but the
    // count so far is kept.
    app.restart();
    assert!(app.mail.is_locked());
    assert_eq!(app.state().await["lock"]["reason"], "offline");

    // Set back during the countdown: the countdown goes on.
    fake.lock().check_in_status = None;
    app.host.check_in().await;
    fake.lock().check_in_status = Some(503);
    app.clock.pass(5 * DAY);
    let left = app.state().await["offline"]["secondsLeft"]
        .as_u64()
        .unwrap();
    assert_eq!(left, 2 * DAY);
    app.clock.set_wall(app.clock.wall() - 4 * DAY_I64);
    app.clock.pass(60);
    let after = app.state().await["offline"]["secondsLeft"]
        .as_u64()
        .unwrap();
    assert_eq!(after, 2 * DAY - 60, "the count did not go back");

    // Time passes while the app is closed: counted from the saved checkpoint.
    app.clock.pass_wall_only(i64::try_from(DAY).unwrap());
    app.restart();
    let after = app.state().await["offline"]["secondsLeft"]
        .as_u64()
        .unwrap();
    assert_eq!(after, DAY - 60);
}

#[tokio::test]
async fn a_computer_that_slept_counts_the_wall_clock() {
    let fake = Fake::start().await;
    let app = App::new("slept");
    app.link(&fake).await;
    fake.lock().check_in_status = Some(503);
    // The monotonic clock stood still (sleep), the wall clock moved a week.
    app.clock.pass_wall_only(i64::try_from(7 * DAY).unwrap());
    assert_eq!(app.state().await["state"], "locked");
}

// ---------------------------------------------------------------------------
// Unlinked, Sign In Again, recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unlinked_returns_to_standalone_and_forgets_the_server_and_token() {
    let fake = Fake::start().await;
    let app = App::new("unlinked");
    app.link(&fake).await;
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    assert!(app.mail.is_locked());

    fake.set_verdict("unlinked");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let state = app.state().await;
    assert_eq!(state["state"], "standalone");
    assert_eq!(state["unlinked"]["server"], fake.url);
    assert!(state["server"].is_null());
    assert!(app.stored_token().is_none());
    assert!(!app.mail.is_locked());
    assert!(mail::dispatch(&app.mail, "mail_accounts", json!({}))
        .await
        .is_ok());
    // Nothing is asked of the server any more.
    let before = fake.seen("/check-in").len();
    assert_eq!(app.host.check_in().await, CheckIn::NotLinked);
    assert_eq!(fake.seen("/check-in").len(), before);
    // Standalone again: it may be linked again from the app.
    app.link(&fake).await;
    assert!(app.state().await["unlinked"].is_null());
}

#[tokio::test]
async fn sign_in_again_replaces_the_token() {
    let fake = Fake::start().await;
    let app = App::new("sign-in");
    app.link(&fake).await;
    let old = app.stored_token().unwrap();

    // Not needed while active.
    let err = app.call("link_sign_in_again", json!({})).await.unwrap_err();
    assert_eq!(err.status, 409);

    fake.set_verdict("locked:sign_in_required");
    app.host.check_in().await;
    let pending = app.call("link_sign_in_again", json!({})).await.unwrap();
    assert_eq!(pending["kind"], "sign_in");
    let asked = fake.seen("/sign-in-requests");
    assert_eq!(
        asked[0].authorization.as_deref(),
        Some(format!("Bearer {old}").as_str())
    );
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    fake.approve();
    assert_eq!(waiter.await.unwrap().unwrap(), WaitOutcome::Linked);
    let new = app.stored_token().unwrap();
    assert_ne!(old, new);
    // The old token no longer works on the server; the new one checked in.
    assert_eq!(fake.tokens(), std::slice::from_ref(&new));
    let state = app.state().await;
    assert_eq!(state["state"], "linked", "{state}");
    assert!(!app.mail.is_locked());
    let last = fake.seen("/check-in").last().cloned().unwrap();
    assert_eq!(
        last.authorization.as_deref(),
        Some(format!("Bearer {new}").as_str())
    );
    assert!(!app.file().contains(&new));
}

#[tokio::test]
async fn a_token_without_its_file_is_still_linked_and_locked_until_checked() {
    let fake = Fake::start().await;
    let mut app = App::new("recovered");
    app.link(&fake).await;
    std::fs::remove_file(app.dir.join(LINK_FILE)).unwrap();
    app.restart();
    let state = app.state().await;
    assert_eq!(state["state"], "locked");
    assert_eq!(state["server"], fake.url);
    assert!(app.mail.is_locked());
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(app.state().await["state"], "linked");
    assert!(!app.mail.is_locked());
}

#[tokio::test]
async fn a_missing_token_locks_like_a_forgotten_one() {
    let fake = Fake::start().await;
    let app = App::new("no-token");
    app.link(&fake).await;
    app.tokens.delete_device_token().unwrap();
    assert_eq!(app.host.check_in().await, CheckIn::Forgotten);
    assert_eq!(app.state().await["lock"]["reason"], "unknown_to_server");
}

#[test]
fn the_saved_file_round_trips_and_a_damaged_one_reads_as_unreadable() {
    let dir = test_dir("saved");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LINK_FILE);
    assert_eq!(saved::load(&path), saved::Loaded::Missing);
    let value = saved::Saved::default();
    saved::store(&path, &value).unwrap();
    assert_eq!(saved::load(&path), saved::Loaded::Read(Box::new(value)));
    std::fs::write(&path, b"{not json").unwrap();
    assert_eq!(saved::load(&path), saved::Loaded::Unreadable);
    std::fs::write(&path, br#"{"v":9}"#).unwrap();
    assert_eq!(saved::load(&path), saved::Loaded::Unreadable);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// The shapes the web client reads (`web/src/api/desktopLinkWire.json`, which
// `web/src/link/link.test.tsx` parses with the real client)
// ---------------------------------------------------------------------------

const WIRE: &str = include_str!("../../../../../web/src/api/desktopLinkWire.json");

#[test]
#[allow(clippy::too_many_lines)] // One example per state of the fixture.
fn the_link_views_match_what_the_web_client_reads() {
    use super::{FlowKind, LinkStateView, LockView, OfflineView, PendingView, LOCK_REASONS};
    use crate::commands::link::{AddressView, WaitView, LINK_COMMANDS};

    let wire: Value = serde_json::from_str(WIRE).expect("desktopLinkWire.json is JSON");
    let server = "https://webmail.example.com".to_owned();
    let person = Some(saved::Owner {
        name: "Dana Reyes".into(),
        email: "dana@example.com".into(),
    });
    let pending = |kind| PendingView {
        kind,
        server: server.clone(),
        code: "K7Q-4MX".into(),
        browser_address: "https://webmail.example.com/link-device?request=abc".into(),
        expires_at: 1_795_000_600,
    };
    let standalone = LinkStateView {
        state: "standalone",
        server: None,
        person: None,
        linked_at: None,
        last_check_in: None,
        unreachable: false,
        offline: None,
        lock: None,
        unlinked: None,
        pending: None,
    };
    let linked = LinkStateView {
        state: "linked",
        server: Some(server.clone()),
        person,
        linked_at: Some(1_795_000_000),
        last_check_in: Some(1_795_100_000),
        ..standalone.clone()
    };
    let views = [
        ("standalone", standalone.clone()),
        (
            "unlinked",
            LinkStateView {
                unlinked: Some(saved::UnlinkedNotice {
                    server: server.clone(),
                    at: 1_795_200_000,
                }),
                ..standalone.clone()
            },
        ),
        (
            "waiting",
            LinkStateView {
                pending: Some(pending(FlowKind::Link)),
                ..standalone.clone()
            },
        ),
        ("linked", linked.clone()),
        (
            "offline",
            LinkStateView {
                unreachable: true,
                offline: Some(OfflineView {
                    seconds_left: 187_200,
                    lock_at: 1_795_300_000,
                    limit_seconds: 604_800,
                }),
                ..linked.clone()
            },
        ),
        (
            "locked",
            LinkStateView {
                state: "locked",
                lock: Some(LockView {
                    reason: "sign_in_required",
                    administrator_contact: Some("it@example.com".into()),
                }),
                pending: Some(pending(FlowKind::SignIn)),
                ..linked.clone()
            },
        ),
    ];
    let names = wire["states"].as_object().unwrap();
    assert_eq!(
        names.len(),
        views.len(),
        "a state in the fixture is not checked"
    );
    for (name, view) in views {
        assert_eq!(
            serde_json::to_value(&view).unwrap(),
            wire["states"][name],
            "state {name}"
        );
    }
    assert_eq!(wire["commands"], json!(LINK_COMMANDS));
    assert_eq!(wire["lockReasons"], json!(LOCK_REASONS));
    let outcomes = [
        WaitOutcome::Linked,
        WaitOutcome::Denied,
        WaitOutcome::Expired,
        WaitOutcome::Cancelled,
    ];
    assert_eq!(wire["waitOutcomes"], json!(outcomes));
    assert_eq!(
        serde_json::to_value(AddressView {
            server_address: server.clone()
        })
        .unwrap(),
        wire["address"]
    );
    let wait = serde_json::to_value(WaitView {
        outcome: WaitOutcome::Linked,
        state: linked,
    })
    .unwrap();
    assert_eq!(wait["state"], wire["states"]["linked"]);
}

#[test]
fn device_details_are_cleaned_to_the_servers_limits() {
    let d = DeviceInfo::new(&format!(" {}\u{7}", "N".repeat(80)), "", "1.2.3");
    assert_eq!(d.name.chars().count(), 64);
    assert!(!d.name.contains('\u{7}'));
    assert_eq!(d.platform, "Unknown");
    assert_eq!(DeviceInfo::new("", "Windows", "1").name, "WeMailIt Desktop");
}
