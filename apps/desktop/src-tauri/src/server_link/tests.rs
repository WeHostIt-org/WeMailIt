//! The link to a WeMailIt server against a small fake server inside the test
//! (plain HTTP on 127.0.0.1, which only debug builds allow): never a real
//! server. The device token lives in [`MemoryDeviceTokenStore`], the clocks
//! are [`TestClock`]s, the browser is a stand-in that records what it was
//! asked to open.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
use super::{
    AccountPage, AccountPageView, Browser, CheckIn, DeviceInfo, LinkConfig, LinkConfirm,
    LinkEvents, LinkHost, Pace, WaitOutcome,
};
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
    /// When it was answered, on tokio's clock (paused in some tests).
    at: tokio::time::Instant,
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
    /// The error `code` of those answers (`x` when not set).
    check_in_code: Option<&'static str>,
    /// Answer the next link request with this status.
    create_status: Option<u16>,
    /// Answer check-ins only after this long (the answer is decided then).
    check_in_delay: Option<Duration>,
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
                    let delay = state.lock().unwrap().check_in_delay;
                    if let Some(delay) = delay.filter(|_| path.ends_with("/check-in")) {
                        tokio::time::sleep(delay).await;
                    }
                    let (status, headers, text) = {
                        let mut s = state.lock().unwrap();
                        s.seen.push(Seen {
                            path: path.clone(),
                            authorization: authorization.clone(),
                            body: body.clone(),
                            at: tokio::time::Instant::now(),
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
            "expiresInSeconds": 600,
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
                    json!({"code": s.check_in_code.unwrap_or("x"), "message": "x"}).to_string(),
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
    /// Open In Your Browser: the addresses asked for with a wait for the answer.
    waited: Mutex<Vec<String>>,
    /// The system answers that no browser took the address.
    fail: AtomicBool,
    /// The system does not answer (a dialog of its own stays open) until
    /// [`FakeBrowser::release`]; the app then waits only `limit`.
    hold: AtomicBool,
    released: Mutex<bool>,
    answer_now: std::sync::Condvar,
    /// How long the app waits for an answer (the app's own limit if `None`).
    limit: Mutex<Option<Duration>>,
}

impl FakeBrowser {
    /// The system answers every held call (its blocking thread ends).
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.answer_now.notify_all();
    }
}

impl Browser for FakeBrowser {
    fn open(&self, url: &Url) -> bool {
        self.opened.lock().unwrap().push(url.to_string());
        true
    }

    fn open_and_wait(&self, url: &Url) -> bool {
        self.waited.lock().unwrap().push(url.to_string());
        if self.hold.load(Ordering::SeqCst) {
            let mut released = self.released.lock().unwrap();
            while !*released {
                released = self.answer_now.wait(released).unwrap();
            }
            // Answered too late: "opened", which the app no longer hears.
            return true;
        }
        !self.fail.load(Ordering::SeqCst)
    }

    fn answer_within(&self) -> Duration {
        self.limit
            .lock()
            .unwrap()
            .unwrap_or(super::account_pages::OPEN_WAIT)
    }
}

/// Releases a held browser call when dropped, also when a test fails.
struct ReleaseBrowserOnDrop(Arc<FakeBrowser>);

impl Drop for ReleaseBrowserOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The native confirmation: answers `yes` (unless told otherwise) and
/// records the servers it named. With `hold` set, a dialog stays open until
/// [`FakeConfirm::release`]; `opened` says when one is on screen. No test
/// waits a set time for a dialog: the dialog runs on a blocking thread whose
/// start is not ordered with the test.
#[derive(Debug, Default)]
struct FakeConfirm {
    no: AtomicBool,
    asked: Mutex<Vec<String>>,
    hold: AtomicBool,
    released: Mutex<bool>,
    answer_now: std::sync::Condvar,
    opened: tokio::sync::Notify,
}

impl FakeConfirm {
    /// The servers named so far (the lock is not held after this returns).
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// The person answers every held dialog.
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.answer_now.notify_all();
    }
}

/// Releases held dialogs when dropped, also when a test fails while one is
/// held (its blocking thread would otherwise wait forever).
struct ReleaseOnDrop(Arc<FakeConfirm>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl LinkConfirm for FakeConfirm {
    fn confirm(&self, server: &str) -> bool {
        self.asked.lock().unwrap().push(server.to_owned());
        self.opened.notify_one();
        if self.hold.load(Ordering::SeqCst) {
            let mut released = self.released.lock().unwrap();
            while !*released {
                released = self.answer_now.wait(released).unwrap();
            }
        }
        !self.no.load(Ordering::SeqCst)
    }
}

/// The window: records each lock change it is told of.
#[derive(Debug, Default)]
struct FakeEvents {
    told: Mutex<Vec<bool>>,
}

impl LinkEvents for FakeEvents {
    fn lock_changed(&self, locked: bool) {
        self.told.lock().unwrap().push(locked);
    }
}

/// A new, empty folder of its own for one app. Never one named after the
/// process id and a counter: a folder an earlier run left behind (its files
/// still open when it ended) was found again by a later process that got the
/// same id, with that run's link file in it, and the app started linked
/// ("This app is linked", 409).
fn test_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(&format!("link-{name}-"))
        .tempdir_in(&base)
        .unwrap()
        .keep()
}

/// Removes an app's folder once everything that had its files open is gone
/// (the last field of [`App`], so dropped after the engine and the hosts).
struct RemoveDir(PathBuf);

impl Drop for RemoveDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct App {
    host: LinkHost,
    mail: MailHost,
    tokens: Arc<MemoryDeviceTokenStore>,
    clock: Arc<TestClock>,
    browser: Arc<FakeBrowser>,
    confirm: Arc<FakeConfirm>,
    events: Arc<FakeEvents>,
    pace: Pace,
    dir: PathBuf,
    _engine: EngineHost,
    /// Last: removes `dir` after the fields above closed its files.
    _remove: RemoveDir,
}

/// So many starts in a row that only the pacing test meets the limit.
const NO_PACE: Pace = Pace {
    burst: 1000,
    every: Duration::from_millis(1),
};

impl App {
    /// A desktop app with a real (empty) mail engine on a temporary folder.
    fn new(name: &str) -> Self {
        Self::with_pace(name, NO_PACE)
    }

    fn with_pace(name: &str, pace: Pace) -> Self {
        let dir = test_dir(name);
        let engine = engine_host::open(
            crate::paths::prepare(dir.clone()).unwrap(),
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap();
        let mail = MailHost::new(Some(engine.engine().clone()));
        let mut app = Self {
            // A stand-in with nothing behind it, replaced just below by the
            // app's own (which needs the other fields).
            host: LinkHost::open(LinkConfig {
                http: LinkHttp::new(ConnectPolicy::desktop()),
                tokens: None,
                file: None,
                clock: Arc::new(TestClock::new(START)),
                mail: MailHost::new(None),
                browser: Arc::new(FakeBrowser::default()),
                confirm: Arc::new(FakeConfirm::default()),
                events: Arc::new(FakeEvents::default()),
                device: DeviceInfo::new("x", "x", "x"),
                unit: Duration::from_millis(5),
                pace,
            }),
            mail,
            tokens: Arc::new(MemoryDeviceTokenStore::default()),
            clock: Arc::new(TestClock::new(START)),
            browser: Arc::new(FakeBrowser::default()),
            confirm: Arc::new(FakeConfirm::default()),
            events: Arc::new(FakeEvents::default()),
            pace,
            _remove: RemoveDir(dir.clone()),
            dir,
            _engine: engine,
        };
        app.host = app.open_host();
        app
    }

    fn open_host(&self) -> LinkHost {
        LinkHost::open(LinkConfig {
            http: LinkHttp::new(ConnectPolicy::desktop()).allow_plain_loopback(),
            tokens: Some(self.tokens.clone() as Arc<dyn DeviceTokenStore>),
            file: Some(self.dir.join(LINK_FILE)),
            clock: self.clock.clone(),
            mail: self.mail.clone(),
            browser: self.browser.clone(),
            confirm: self.confirm.clone(),
            events: self.events.clone(),
            device: DeviceInfo::new("PRIYA-DESK", "Windows 11", "0.9.0"),
            unit: Duration::from_millis(5),
            pace: self.pace,
        })
    }

    /// The app is closed and opened again: a new process (its monotonic
    /// clock starts again), the same files and secret store.
    fn restart(&mut self) {
        let clock = Arc::new(TestClock::new(self.clock.wall()));
        self.clock = clock;
        self.mail.set_locked(false);
        self.host = self.open_host();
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
        json!({"deviceName": "PRIYA-DESK", "platform": "Windows 11", "appVersion": "0.9.0"})
    );
    assert!(ask.authorization.is_none());
    // The person confirmed this server in the native dialog first.
    assert_eq!(
        *app.confirm.asked.lock().unwrap(),
        std::slice::from_ref(&fake.url)
    );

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
        json!({"deviceName": "PRIYA-DESK", "platform": "Windows 11", "appVersion": "0.9.0", "mailAccounts": 0})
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
    // The server is busy for a moment (`503 server_busy`): its own answer,
    // `503 server_busy` with the server's `Retry-After` and the server's
    // words; never "could not reach" or "check the address".
    fake.lock().create_status = Some(503);
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 503);
    assert_eq!(err.code.as_str(), "server_busy");
    assert_eq!(
        err.message,
        "The server is busy right now. Wait a moment and try again."
    );
    assert_eq!(err.retry_after_seconds, Some(9));
    assert!(!err.message.contains("reach"), "{}", err.message);
    // Nothing was linked, and nothing opened in the browser.
    assert_eq!(app.state().await["state"], "standalone");
    assert!(app.stored_token().is_none());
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
async fn a_token_that_cannot_be_stored_links_nothing_here_and_says_the_device_is_left() {
    let fake = Fake::start().await;
    let app = App::new("store-fails");
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    app.tokens.fail.store(true, Ordering::SeqCst);
    fake.approve();
    let err = app.host.wait().await.unwrap_err();
    assert_eq!(err.status, 500);
    assert!(
        err.message.contains("remove the new device"),
        "{}",
        err.message
    );
    assert_eq!(app.state().await["state"], "standalone");
    assert!(!app.file().contains("device-token"));
    // The server made the device: it is left there for the administrator.
    assert_eq!(fake.tokens().len(), 1);
    assert!(app.stored_token().is_none());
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
    assert_eq!(state["busy"], false);
}

#[tokio::test]
async fn a_busy_server_is_told_apart_from_an_unreachable_one_and_changes_nothing() {
    let fake = Fake::start().await;
    let app = App::new("busy");
    app.link(&fake).await;
    let token = app.stored_token().unwrap();
    app.clock.pass(2 * DAY);

    // `503 server_busy` with `Retry-After: 7`: busy, not unreachable; the
    // link, its token and the verdict stay; the wait is the server's.
    fake.lock().check_in_status = Some(503);
    fake.lock().check_in_code = Some("server_busy");
    assert_eq!(app.host.check_in().await, CheckIn::Busy(7));
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["busy"], true);
    assert_eq!(state["unreachable"], false);
    assert!(state["lock"].is_null());
    assert_eq!(app.stored_token().as_deref(), Some(token.as_str()));
    assert!(!app.mail.is_locked());
    // Try Again answers the state, busy too (not an error, not a sign-in).
    let state = app.call("link_check_now", json!({})).await.unwrap();
    assert_eq!(state["busy"], true);
    assert_eq!(state["unreachable"], false);
    assert_eq!(state["state"], "linked");
    // Nothing was confirmed: the offline time keeps counting.
    app.clock.pass(3 * DAY);
    assert_eq!(app.state().await["offline"]["secondsLeft"], 2 * DAY);

    // A 503 without the server's code (a proxy's page while the server is
    // down) is not believed to be the server: not reached.
    fake.lock().check_in_code = None;
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    let state = app.state().await;
    assert_eq!(state["busy"], false);
    assert_eq!(state["unreachable"], true);

    // A locked app found busy stays locked as it was: busy is not a verdict.
    fake.lock().check_in_status = None;
    fake.set_verdict("locked:administrator");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    fake.lock().check_in_status = Some(503);
    fake.lock().check_in_code = Some("server_busy");
    assert_eq!(app.host.check_in().await, CheckIn::Busy(7));
    let state = app.state().await;
    assert_eq!(state["state"], "locked");
    assert_eq!(state["lock"]["reason"], "administrator");
    assert_eq!(state["busy"], true);
    assert_eq!(app.stored_token().as_deref(), Some(token.as_str()));

    // Reached again: busy is cleared.
    fake.lock().check_in_status = None;
    fake.lock().check_in_code = None;
    fake.set_verdict("active");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["busy"], false);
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
    // Its own text: nothing says the app was offline.
    assert_eq!(state["lock"]["reason"], "check_needed");
    assert!(state["offline"].is_null());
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
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "unknown_to_server");
    assert_eq!(state["lock"]["linkLost"], false);
}

#[test]
fn the_saved_file_round_trips_sealed_and_a_damaged_one_reads_as_unreadable() {
    let dir = test_dir("saved");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LINK_FILE);
    let key = saved::new_key().unwrap();
    assert_eq!(saved::load(&path, Some(&key)), saved::Loaded::Missing);
    let value = saved::Saved {
        link: Some(saved::SavedLink::recovered(
            "https://webmail.example.com",
            START,
        )),
        ..saved::Saved::default()
    };
    saved::store(&path, &value, Some(&key)).unwrap();
    assert_eq!(
        saved::load(&path, Some(&key)),
        saved::Loaded::Read {
            saved: Box::new(value.clone()),
            sealed: true
        }
    );
    // Another key, or none: read, but not sealed.
    let other = saved::new_key().unwrap();
    assert!(matches!(
        saved::load(&path, Some(&other)),
        saved::Loaded::Read { sealed: false, .. }
    ));
    assert!(matches!(
        saved::load(&path, None),
        saved::Loaded::Read { sealed: false, .. }
    ));
    // One value edited: not sealed.
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("\"checkNeeded\": true", "\"checkNeeded\": false"),
    )
    .unwrap();
    assert!(matches!(
        saved::load(&path, Some(&key)),
        saved::Loaded::Read { sealed: false, .. }
    ));
    std::fs::write(&path, b"{not json").unwrap();
    assert_eq!(saved::load(&path, Some(&key)), saved::Loaded::Unreadable);
    std::fs::write(&path, br#"{"v":9}"#).unwrap();
    assert_eq!(saved::load(&path, Some(&key)), saved::Loaded::Unreadable);
    // No temporary file is left behind.
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [LINK_FILE]);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// The shapes the web client reads (`web/src/api/desktopLinkWire.json`, which
// `web/src/link/link.test.tsx` parses with the real client)
// ---------------------------------------------------------------------------

const WIRE: &str = include_str!("../../../../../web/src/api/desktopLinkWire.json");

/// The values that differ between a run and the fixture (the fake server's
/// address and port, the times, the person and the code): taken from the
/// fixture where both have a value, so everything else is compared as the
/// real host produced it.
const VOLATILE: &[&[&str]] = &[
    &["server"],
    &["person"],
    &["linkedAt"],
    &["lastCheckIn"],
    &["offline", "lockAt"],
    &["lock", "administratorContact"],
    &["unlinked", "server"],
    &["unlinked", "at"],
    &["pending", "server"],
    &["pending", "code"],
    &["pending", "browserAddress"],
    &["pending", "expiresAt"],
];

fn as_in_fixture(mut real: Value, wire: &Value) -> Value {
    for path in VOLATILE {
        let from = path.iter().try_fold(wire, |v, k| v.get(*k));
        let to = path.iter().try_fold(&mut real, |v, k| v.get_mut(*k));
        if let (Some(from), Some(to)) = (from, to) {
            if !from.is_null() && !to.is_null() {
                *to = from.clone();
            }
        }
    }
    real
}

#[tokio::test]
async fn the_link_views_match_what_the_web_client_reads() {
    use super::LOCK_REASONS;
    use crate::commands::link::{AddressView, LINK_COMMANDS};

    let wire: Value = serde_json::from_str(WIRE).expect("desktopLinkWire.json is JSON");
    let fake = Fake::start().await;
    let app = App::new("wire");
    // Every state from the real host, as `link_state` and `link_wait` answer.
    let mut real = serde_json::Map::new();
    real.insert("standalone".into(), app.state().await);
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    real.insert("waiting".into(), app.state().await);
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { link::dispatch(&host, "link_wait", json!({})).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    fake.approve();
    let done = waiter.await.unwrap().unwrap();
    real.insert("linked".into(), app.state().await);
    assert_eq!(done["state"], real["linked"], "link_wait answers the state");

    // The server is busy for a moment (`503 server_busy`).
    fake.lock().check_in_status = Some(503);
    fake.lock().check_in_code = Some("server_busy");
    assert_eq!(app.host.check_in().await, CheckIn::Busy(7));
    real.insert("busy".into(), app.state().await);
    fake.lock().check_in_code = None;

    // 5 days and 4 hours without the server: 52 hours left.
    fake.lock().check_in_status = Some(503);
    app.clock.pass(7 * DAY - 187_200);
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    real.insert("offline".into(), app.state().await);
    fake.lock().check_in_status = None;

    fake.set_verdict("locked:sign_in_required");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    app.call("link_sign_in_again", json!({})).await.unwrap();
    real.insert("locked".into(), app.state().await);
    app.call("link_cancel", json!({})).await.unwrap();

    fake.set_verdict("unlinked");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    real.insert("unlinked".into(), app.state().await);

    let sorted = |keys: Vec<&String>| {
        let mut keys: Vec<String> = keys.into_iter().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        sorted(wire["states"].as_object().unwrap().keys().collect()),
        sorted(real.keys().collect()),
        "every state of the fixture comes from the host"
    );
    for (name, view) in real {
        assert_eq!(
            as_in_fixture(view, &wire["states"][&name]),
            wire["states"][&name],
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
            server_address: "https://webmail.example.com".into()
        })
        .unwrap(),
        wire["address"]
    );
    assert_eq!(
        wire["accountPages"],
        json!([AccountPage::MailAccounts, AccountPage::SignInMethods])
    );
    assert_eq!(
        serde_json::to_value(AccountPageView {
            page: AccountPage::MailAccounts,
            address: super::account_pages::page_address(
                "https://webmail.example.com",
                AccountPage::MailAccounts
            )
            .unwrap()
            .to_string(),
            opened: true,
        })
        .unwrap(),
        wire["accountPage"]
    );
}

#[test]
fn device_details_are_cleaned_to_the_servers_limits() {
    let d = DeviceInfo::new(&format!(" {}\u{7}", "N".repeat(80)), "", "1.2.3");
    assert_eq!(d.name.chars().count(), 64);
    assert!(!d.name.contains('\u{7}'));
    assert_eq!(d.platform, "Unknown");
    assert_eq!(DeviceInfo::new("", "Windows", "1").name, "WeMailIt Desktop");
}

#[test]
fn the_platform_names_the_windows_version_only() {
    use super::platform_name;
    assert_eq!(platform_name(10, 26_200, false), "Windows 11");
    assert_eq!(platform_name(10, 22_000, false), "Windows 11");
    assert_eq!(platform_name(10, 19_045, false), "Windows 10");
    assert_eq!(platform_name(10, 20_348, true), "Windows Server");
    assert_eq!(platform_name(6, 9_600, false), "Windows");
}

#[test]
fn texts_and_times_read_back_are_cut_and_bounded() {
    let link = saved::SavedLink {
        device_id: format!("d\u{1b}{}", "x".repeat(500)),
        person: Some(saved::Owner {
            name: "N\n".repeat(400),
            email: "e".repeat(1000),
        }),
        administrator_contact: Some(format!("\u{7}{}", "a".repeat(1000))),
        check_in_seconds: 0,
        offline_limit_seconds: u64::MAX,
        offline_warning_seconds: u64::MAX,
        checkpoint_wall: i64::MIN,
        ..saved::SavedLink::recovered("https://webmail.example.com", START)
    }
    .bounded();
    assert_eq!(link.device_id.chars().count(), saved::MAX_DEVICE_ID);
    assert!(!link.device_id.contains('\u{1b}'));
    let person = link.person.unwrap();
    assert_eq!(person.name.chars().count(), saved::MAX_NAME);
    assert!(!person.name.contains('\n'));
    assert_eq!(person.email.chars().count(), saved::MAX_ADDRESS);
    let contact = link.administrator_contact.unwrap();
    assert_eq!(contact.chars().count(), saved::MAX_ADDRESS);
    assert!(!contact.contains('\u{7}'));
    assert_eq!(link.check_in_seconds, 60);
    assert_eq!(link.offline_limit_seconds, 90 * DAY);
    assert_eq!(link.offline_warning_seconds, 90 * DAY);
    assert_eq!(link.checkpoint_wall, 0);
}

// ---------------------------------------------------------------------------
// What is believed at start (sec M1, M2, L3; review M1, L3, L7)
// ---------------------------------------------------------------------------

/// Edits `server-link.json` as someone with the Windows account could.
fn edit_file(app: &App, edit: impl FnOnce(&mut Value)) {
    let path = app.dir.join(LINK_FILE);
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    edit(&mut value);
    std::fs::write(&path, value.to_string()).unwrap();
}

#[tokio::test]
async fn an_edited_file_lifts_no_lock_and_no_limit() {
    let fake = Fake::start().await;
    let mut app = App::new("edited");
    app.link(&fake).await;
    assert!(app.file().contains("\"mac\""), "the file is sealed");
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    assert!(app.mail.is_locked());

    // Unlocked, no offline time, no limit, no pause, a checkpoint that
    // would overflow; and the server made unreachable.
    edit_file(&app, |v| {
        v["link"]["verdict"] = json!({"status": "active"});
        v["link"]["offlineSeconds"] = json!(0);
        v["link"]["offlineLimitSeconds"] = json!(u64::MAX);
        v["link"]["checkInSeconds"] = json!(0);
        v["link"]["checkpointWall"] = json!(i64::MIN);
    });
    fake.lock().check_in_status = Some(503);
    app.restart();
    assert!(app.mail.is_locked(), "locked from the first moment");
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "administrator", "{state}");
    // The server's bounds hold for what the file says (5 ms is one second).
    assert!(app.host.check_in_interval() >= Duration::from_millis(5 * 60));
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    assert_eq!(app.state().await["state"], "locked");

    // With the seal gone too, the file is still not believed: locked until
    // the server is reached.
    edit_file(&app, |v| v["link"]["verdict"] = json!({"status": "active"}));
    app.tokens.delete_seal();
    app.restart();
    assert!(app.mail.is_locked());
    assert_eq!(app.state().await["lock"]["reason"], "check_needed");
    // The server's answer decides.
    fake.lock().check_in_status = None;
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(app.state().await["lock"]["reason"], "administrator");
    fake.set_verdict("active");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(app.state().await["state"], "linked");
}

#[tokio::test]
async fn an_older_copy_of_the_file_does_not_lower_the_offline_count() {
    let fake = Fake::start().await;
    let mut app = App::new("replayed");
    app.link(&fake).await;
    fake.lock().check_in_status = Some(503);
    app.clock.pass(2 * DAY);
    assert!(app.state().await["offline"].is_null());
    let early = app.file();
    app.clock.pass(3 * DAY);
    assert_eq!(app.state().await["offline"]["secondsLeft"], 2 * DAY);
    // The copy from 3 days ago is put back (it is sealed: the app wrote it).
    std::fs::write(app.dir.join(LINK_FILE), &early).unwrap();
    app.restart();
    // The guard's count wins; the old checkpoint adds its 3 days on top.
    let state = app.state().await;
    assert_eq!(state["state"], "locked", "{state}");
    assert_eq!(state["lock"]["reason"], "offline");
}

#[tokio::test]
async fn a_token_that_is_gone_never_lifts_an_administrator_or_blocked_lock() {
    let fake = Fake::start().await;
    let mut app = App::new("gone-locked");
    app.link(&fake).await;
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    // Only the token's entry is removed.
    app.tokens.delete_device_token().unwrap();
    assert_eq!(app.host.check_in().await, CheckIn::Forgotten);
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "administrator", "{state}");
    assert_eq!(state["lock"]["linkLost"], true);
    // No Link Again.
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert!(
        app.confirm.asked.lock().unwrap().len() == 1,
        "only the first link asked"
    );
    // Also after a restart.
    app.restart();
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "administrator");
    assert_eq!(state["lock"]["linkLost"], true);

    // A blocked person whose device the server forgot: the same.
    let other = App::new("gone-blocked");
    other.link(&fake).await;
    fake.set_verdict("locked:person_blocked");
    other.host.check_in().await;
    fake.forget_tokens();
    assert_eq!(other.host.check_in().await, CheckIn::Forgotten);
    let state = other.state().await;
    assert_eq!(state["lock"]["reason"], "person_blocked");
    assert_eq!(state["lock"]["linkLost"], true);
}

#[tokio::test]
async fn a_secret_store_that_cannot_be_read_at_start_locks() {
    let fake = Fake::start().await;
    let mut app = App::new("unreadable-store");
    app.link(&fake).await;
    // Nothing believed is left but the token, which cannot be read.
    std::fs::remove_file(app.dir.join(LINK_FILE)).unwrap();
    app.tokens.delete_seal();
    app.tokens.fail_reads.store(true, Ordering::SeqCst);
    app.restart();
    let state = app.state().await;
    assert_eq!(state["state"], "locked", "{state}");
    assert_eq!(state["lock"]["reason"], "check_needed");
    assert!(app.mail.is_locked());
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    // Readable again: the link is recovered and checked.
    app.tokens.fail_reads.store(false, Ordering::SeqCst);
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["server"], fake.url);

    // A standalone app whose sealed file says so stays standalone.
    let mut alone = App::new("unreadable-alone");
    alone.tokens.fail_reads.store(true, Ordering::SeqCst);
    alone.restart();
    assert_eq!(alone.state().await["state"], "standalone");
}

#[tokio::test]
async fn an_unlink_is_kept_even_when_saves_race_or_the_token_cannot_be_removed() {
    let fake = Fake::start().await;
    let mut app = App::new("unlink-kept");
    app.link(&fake).await;
    fake.set_verdict("unlinked");
    // The token (and the seal) cannot be written now.
    app.tokens.fail.store(true, Ordering::SeqCst);
    // The page asks for the state while the check-in applies the unlink.
    let mut askers = Vec::new();
    for _ in 0..20 {
        let host = app.host.clone();
        askers.push(tokio::spawn(async move {
            link::dispatch(&host, "link_state", json!({})).await
        }));
    }
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    for asker in askers {
        asker.await.unwrap().unwrap();
    }
    assert_eq!(app.state().await["state"], "standalone");
    assert!(app.stored_token().is_some(), "could not be removed");

    // The seal entry could not record the unlink, so the next start does not
    // believe it from the file alone: locked until the server says so again.
    app.tokens.fail.store(false, Ordering::SeqCst);
    app.restart();
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "check_needed", "{state}");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let state = app.state().await;
    assert_eq!(state["state"], "standalone", "{state}");
    assert!(app.stored_token().is_none());

    // When the seal entry did record it, a token left by a crash is removed
    // at the next start and the app stays standalone.
    let mut crashed = App::new("unlink-crash");
    crashed.link(&fake).await;
    let token = crashed.tokens.device_token().unwrap().unwrap();
    fake.set_verdict("unlinked");
    assert_eq!(crashed.host.check_in().await, CheckIn::Reached);
    // As if the app stopped before the token was removed.
    crashed
        .tokens
        .set_device_token(&token.server, token.token)
        .unwrap();
    crashed.restart();
    let state = crashed.state().await;
    assert_eq!(state["state"], "standalone", "{state}");
    assert_eq!(state["unlinked"]["server"], fake.url);
    assert!(crashed.stored_token().is_none());
    assert!(!crashed.mail.is_locked());
}

#[tokio::test]
async fn a_token_deleted_and_the_server_edited_stays_locked() {
    // Variant A: locked by the administrator of the server; the token entry
    // removed and the file made to name another server.
    let fake = Fake::start().await;
    let mut app = App::new("variant-a");
    app.link(&fake).await;
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    app.tokens.delete_device_token().unwrap();
    edit_file(&app, |v| {
        v["link"]["server"] = json!("https://other.example.com");
        v["link"]["verdict"] = json!({"status": "active"});
    });
    app.restart();
    let state = app.state().await;
    assert_eq!(state["state"], "locked", "{state}");
    assert_eq!(state["lock"]["reason"], "administrator");
    assert_eq!(
        state["server"], fake.url,
        "the seal entry's server, not the file's"
    );
    assert_eq!(state["lock"]["linkLost"], true);
    // No Link Again, to either server.
    for server in ["https://other.example.com", fake.url.as_str()] {
        let err = app
            .call("link_start", json!({ "serverAddress": server }))
            .await
            .unwrap_err();
        assert_eq!(err.status, 409, "{server}");
    }
    assert!(app.mail.is_locked());
}

#[tokio::test]
async fn a_sealed_file_from_an_earlier_unlink_put_back_stays_locked() {
    // Variant B: linked, unlinked once, linked again; a copy of the file from
    // the unlinked time (sealed with the same key) is put back while the
    // administrator's lock is on.
    let fake = Fake::start().await;
    let mut app = App::new("variant-b");
    app.link(&fake).await;
    fake.set_verdict("unlinked");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    let unlinked_copy = app.file();
    assert!(unlinked_copy.contains("\"mac\""));
    fake.set_verdict("active");
    app.link(&fake).await;
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    assert!(app.mail.is_locked());

    std::fs::write(app.dir.join(LINK_FILE), &unlinked_copy).unwrap();
    app.restart();
    let state = app.state().await;
    assert_eq!(state["state"], "locked", "{state}");
    assert_eq!(state["lock"]["reason"], "administrator");
    assert!(app.stored_token().is_some(), "the token is not a leftover");
    assert!(app.mail.is_locked());
    // The server's answer still decides.
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(app.state().await["lock"]["reason"], "administrator");
}

#[tokio::test]
async fn equal_locks_take_the_seal_entrys_verdict() {
    let fake = Fake::start().await;
    let mut app = App::new("equal-rank");
    app.link(&fake).await;
    fake.set_verdict("locked:sign_in_required");
    app.host.check_in().await;
    // The file says the server forgot the app (as strict): the seal entry's
    // Sign In Again wins, and no Link Again with any account is offered.
    edit_file(&app, |v| {
        v["link"]["verdict"] = json!({"status": "forgotten"});
    });
    fake.lock().check_in_status = Some(503);
    app.restart();
    let state = app.state().await;
    assert_eq!(state["lock"]["reason"], "sign_in_required", "{state}");
}

#[tokio::test]
async fn a_seal_entry_that_cannot_be_read_is_renewed_by_an_active_check_in() {
    let fake = Fake::start().await;
    let mut app = App::new("seal-renewed");
    app.link(&fake).await;
    app.tokens.damage_seal();
    app.restart();
    assert_eq!(app.state().await["lock"]["reason"], "check_needed");
    assert!(
        !app.file().contains("\"mac\""),
        "nothing sealed without a key"
    );
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert!(app.file().contains("\"mac\""), "sealed again");
    assert!(app.tokens.guard().is_some());
    // The next start believes the file again, even offline.
    fake.lock().check_in_status = Some(503);
    app.restart();
    assert_eq!(app.state().await["state"], "linked");
}

#[tokio::test]
async fn asking_for_the_state_does_not_write_the_file_each_time() {
    let fake = Fake::start().await;
    let app = App::new("few-writes");
    app.link(&fake).await;
    let path = app.dir.join(LINK_FILE);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    let text = app.file();
    for _ in 0..20 {
        app.state().await;
    }
    assert_eq!(app.file(), text, "nothing new to save");
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
    // A minute of count is saved.
    fake.lock().check_in_status = Some(503);
    app.clock.pass(61);
    app.state().await;
    assert_ne!(app.file(), text);
}

#[tokio::test]
async fn a_proxys_401_is_not_the_server_forgetting_the_app() {
    let fake = Fake::start().await;
    let app = App::new("proxy-401");
    app.link(&fake).await;
    // A 401 without the server's `unauthenticated` code.
    fake.lock().check_in_status = Some(401);
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    let state = app.state().await;
    assert_eq!(state["state"], "linked");
    assert_eq!(state["unreachable"], true);
}

// ---------------------------------------------------------------------------
// Linking: the human step, the pace, the clock, waiters (sec M3, L1; review
// M2, M3, L2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nothing_is_sent_until_the_person_confirms_the_server() {
    let fake = Fake::start().await;
    let app = App::new("declined");
    app.confirm.no.store(true, Ordering::SeqCst);
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert!(err.message.contains("Nothing was sent"), "{}", err.message);
    assert_eq!(
        *app.confirm.asked.lock().unwrap(),
        std::slice::from_ref(&fake.url)
    );
    assert!(fake.seen("/device-links").is_empty());
    assert!(app.browser.opened.lock().unwrap().is_empty());
    assert_eq!(app.state().await["state"], "standalone");
}

#[tokio::test]
async fn one_confirmation_at_a_time_and_a_pause_after_a_decline() {
    let fake = Fake::start().await;
    let app = App::new("one-dialog");
    // The first dialog stays open until the person answers it (no).
    app.confirm.hold.store(true, Ordering::SeqCst);
    let _answered = ReleaseOnDrop(app.confirm.clone());
    app.confirm.no.store(true, Ordering::SeqCst);
    let first = {
        let host = app.host.clone();
        let url = fake.url.clone();
        tokio::spawn(async move {
            link::dispatch(&host, "link_start", json!({ "serverAddress": url })).await
        })
    };
    // Waits for the dialog itself, not for a set time.
    app.confirm.opened.notified().await;
    let err = app
        .call(
            "link_start",
            json!({ "serverAddress": "https://elsewhere.example.com" }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 409, "{}", err.message);
    assert_eq!(
        app.confirm.asked(),
        std::slice::from_ref(&fake.url),
        "no second dialog"
    );
    app.confirm.release();
    assert_eq!(first.await.unwrap().unwrap_err().status, 409, "declined");

    // Right after a decline: a pause, no dialog.
    app.confirm.hold.store(false, Ordering::SeqCst);
    app.confirm.no.store(false, Ordering::SeqCst);
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 429);
    assert_eq!(app.confirm.asked().len(), 1);
    app.clock.pass(6);
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    assert_eq!(app.confirm.asked().len(), 2);

    // A host name longer than a DNS name is refused before any dialog.
    let long = format!("https://{}.example.com", vec!["a".repeat(60); 5].join("."));
    let err = app
        .call("link_check_address", json!({ "serverAddress": long }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 422);
}

#[tokio::test]
async fn a_late_answer_for_a_replaced_request_leaves_the_new_one_alone() {
    let fake = Fake::start().await;
    let app = App::new("late-old");
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    // The old request is approved just as a new one replaces it.
    let old_poll = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    assert_eq!(old_poll.await.unwrap().unwrap(), WaitOutcome::Cancelled);
    fake.approve();
    // The new request is still the one waited for, and it links.
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Linked);
    assert_eq!(app.state().await["state"], "linked");
}

#[tokio::test]
async fn starting_and_opening_the_browser_are_paced() {
    let fake = Fake::start().await;
    let app = App::with_pace(
        "paced",
        Pace {
            burst: 2,
            every: Duration::from_secs(60),
        },
    );
    for _ in 0..2 {
        app.call("link_start", json!({ "serverAddress": fake.url }))
            .await
            .unwrap();
    }
    let err = app
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 429);
    let err = app.call("link_open_browser", json!({})).await.unwrap_err();
    assert_eq!(err.status, 429);
    let started = fake
        .seen("/device-links")
        .iter()
        .filter(|s| s.path.ends_with("/device-links"))
        .count();
    assert_eq!(started, 2, "the third was not sent");
    assert_eq!(app.confirm.asked.lock().unwrap().len(), 2, "nor asked");
    assert_eq!(app.browser.opened.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_clock_ahead_of_the_servers_still_links() {
    let fake = Fake::start().await;
    let app = App::new("fast-clock");
    // This computer's clock is 20 minutes ahead: by it, `expiresAt` passed.
    app.clock.set_wall(START + 20 * 60);
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    // A minute and a half of signing in.
    app.clock.pass(90);
    tokio::time::sleep(Duration::from_millis(30)).await;
    fake.approve();
    assert_eq!(waiter.await.unwrap().unwrap(), WaitOutcome::Linked);
}

#[tokio::test]
async fn a_second_waiter_joins_the_first_and_a_late_one_gets_the_answer() {
    let fake = Fake::start().await;
    let app = App::new("waiters");
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    // The code panel shown twice (StrictMode, or the page opened again).
    let waiters: Vec<_> = (0..2)
        .map(|_| {
            let host = app.host.clone();
            tokio::spawn(async move { link::dispatch(&host, "link_wait", json!({})).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(30)).await;
    fake.approve();
    for waiter in waiters {
        let done = waiter.await.unwrap().unwrap();
        assert_eq!(done["outcome"], "linked", "{done}");
        assert_eq!(done["state"]["state"], "linked");
    }
    assert_eq!(fake.tokens().len(), 1, "linked once");

    // Linked while nobody waited: the next waiter is told.
    let other = App::new("late-waiter");
    other
        .call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    fake.approve();
    for _ in 0..500 {
        if other.state().await["state"] == "linked" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let done = other.call("link_wait", json!({})).await.unwrap();
    assert_eq!(done["outcome"], "linked", "{done}");
}

#[tokio::test]
async fn only_the_current_request_and_state_can_link() {
    let fake = Fake::start().await;
    let app = App::new("current");
    // A request replaced by a new one: its waiter hears so, and only the
    // new one links.
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    let first = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    app.call("link_start", json!({ "serverAddress": fake.url }))
        .await
        .unwrap();
    assert_eq!(first.await.unwrap().unwrap(), WaitOutcome::Cancelled);
    fake.approve();
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Linked);
    assert_eq!(fake.tokens(), [app.stored_token().unwrap()]);

    // Sign In Again while the server unlinks the app: nothing is linked.
    fake.set_verdict("locked:sign_in_required");
    app.host.check_in().await;
    app.call("link_sign_in_again", json!({})).await.unwrap();
    let waiter = {
        let host = app.host.clone();
        tokio::spawn(async move { host.wait().await })
    };
    fake.set_verdict("unlinked");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(waiter.await.unwrap().unwrap(), WaitOutcome::Cancelled);
    fake.approve();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(app.state().await["state"], "standalone");
    assert!(app.stored_token().is_none());
}

#[tokio::test]
async fn a_late_401_for_the_old_token_leaves_the_new_link_alone() {
    let fake = Fake::start().await;
    let app = App::new("stale-401");
    app.link(&fake).await;
    fake.set_verdict("locked:sign_in_required");
    app.host.check_in().await;
    app.call("link_sign_in_again", json!({})).await.unwrap();
    // A check-in with the old token, answered only after Sign In Again
    // replaced that token on the server.
    fake.lock().check_in_delay = Some(Duration::from_millis(600));
    let stale = {
        let host = app.host.clone();
        tokio::spawn(async move { host.check_in().await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    fake.approve();
    assert_eq!(app.host.wait().await.unwrap(), WaitOutcome::Linked);
    assert_eq!(stale.await.unwrap(), CheckIn::Superseded);
    let after = app.state().await;
    assert_eq!(after["state"], "linked", "{after}");
    fake.lock().check_in_delay = None;
}

// ---------------------------------------------------------------------------
// Counting, the window, background sync, the loop (sec L2, L5; review L9)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn asking_often_loses_no_time() {
    let fake = Fake::start().await;
    let app = App::new("often");
    app.link(&fake).await;
    app.clock.pass(4 * DAY);
    assert_eq!(app.state().await["offline"]["secondsLeft"], 3 * DAY);
    // Ten looks half a second apart, the wall clock held still.
    let wall = app.clock.wall();
    for _ in 0..10 {
        app.clock.pass_mono_millis(500);
        app.clock.set_wall(wall);
        app.state().await;
    }
    assert_eq!(app.state().await["offline"]["secondsLeft"], 3 * DAY - 5);
}

#[tokio::test]
async fn the_window_is_told_and_background_sync_stops_while_locked() {
    let fake = Fake::start().await;
    let app = App::new("told");
    app.link(&fake).await;
    app.mail.start_background_sync(
        crate::commands::mail::background_sync_config(),
        &tokio::runtime::Handle::current(),
    );
    assert!(app.mail.background_sync_running());
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    assert_eq!(*app.events.told.lock().unwrap(), [true]);
    for _ in 0..500 {
        if !app.mail.background_sync_running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!app.mail.background_sync_running(), "stopped while locked");
    fake.set_verdict("active");
    app.host.check_in().await;
    assert_eq!(*app.events.told.lock().unwrap(), [true, false]);
    assert!(app.mail.background_sync_running(), "started again");
    app.mail.stop_background_sync().await;
}

/// The times of the loop's check-ins (those after the first `skip`), once
/// there are at least `n`; waits on tokio's clock, 1 ms at a time.
async fn check_ins(fake: &Fake, skip: usize, n: usize) -> Vec<tokio::time::Instant> {
    for _ in 0..60_000 {
        let at: Vec<_> = fake.seen("/check-in")[skip..]
            .iter()
            .map(|s| s.at)
            .collect();
        if at.len() >= n {
            return at;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("fewer than {n} check-ins in a minute");
}

/// Paused time: the loop waits on tokio's clock, which runs only as fast as
/// the work allows, so a busy machine cannot stretch or squeeze the waits.
/// 5 ms is one second: the 300-second interval is 1.5 s, `Retry-After: 7`
/// is 35 ms.
#[tokio::test(start_paused = true)]
async fn the_loop_checks_in_on_time_and_waits_for_retry_after() {
    let fake = Fake::start().await;
    let app = App::new("loop");
    app.link(&fake).await;
    let interval = app.host.check_in_interval();
    assert_eq!(interval, Duration::from_millis(1500));
    let retry = Duration::from_millis(35);
    // A request takes no time on the paused clock; the slack covers the
    // 1 ms steps of the waiting.
    let slack = Duration::from_millis(20);
    let gaps = |at: &[tokio::time::Instant]| -> Vec<Duration> {
        at.windows(2).map(|w| w[1] - w[0]).collect()
    };
    let skip = fake.seen("/check-in").len();
    let task = tokio::spawn(app.host.clone().run());

    // Answered: at start, then every interval.
    let at = check_ins(&fake, skip, 3).await;
    for gap in gaps(&at[..3]) {
        assert!(gap >= interval && gap <= interval + slack, "{gap:?}");
    }

    // Rate limited: `Retry-After` between check-ins, never the interval.
    fake.lock().check_in_status = Some(429);
    let limited_from = skip + check_ins(&fake, skip, 4).await.len();
    let at = check_ins(&fake, limited_from, 5).await;
    for gap in gaps(&at[..5]) {
        assert!(gap >= retry && gap <= retry + slack, "{gap:?}");
    }

    // The limit is over: the next check-in is answered, and the loop goes
    // back to the interval and keeps going.
    fake.lock().check_in_status = None;
    let answered_from = skip + check_ins(&fake, skip, 1).await.len();
    let at = check_ins(&fake, answered_from, 4).await;
    // The first came one `Retry-After` after the last limited one (it was
    // already waiting); from it on, the interval.
    for gap in gaps(&at[..4]) {
        assert!(gap >= interval && gap <= interval + slack, "{gap:?}");
    }
    assert_eq!(app.state().await["state"], "linked");
    task.abort();
}

// ---------------------------------------------------------------------------
// Open In Your Browser (account pages)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn open_in_your_browser_opens_only_the_linked_servers_two_pages() {
    let fake = Fake::start().await;
    let app = App::new("account-pages");
    app.link(&fake).await;
    let sent_before = fake.lock().seen.len();

    let mail = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap();
    assert_eq!(
        mail,
        json!({
            "page": "mailAccounts",
            "address": format!("{}/settings/mail-accounts", fake.url),
            "opened": true,
        })
    );
    let methods = app
        .call("link_open_account_page", json!({ "page": "signInMethods" }))
        .await
        .unwrap();
    assert_eq!(
        methods["address"],
        format!("{}/settings/sign-in-methods", fake.url)
    );
    assert_eq!(
        *app.browser.waited.lock().unwrap(),
        [
            format!("{}/settings/mail-accounts", fake.url),
            format!("{}/settings/sign-in-methods", fake.url),
        ]
    );
    // Nothing went to the server: the browser signs in there on its own.
    assert_eq!(fake.lock().seen.len(), sent_before);
    // Never the device token in what the window gets.
    let token = app.stored_token().unwrap();
    assert!(!mail.to_string().contains(&token));
}

#[tokio::test]
async fn open_in_your_browser_takes_a_page_name_and_nothing_else() {
    let fake = Fake::start().await;
    let app = App::new("account-pages-args");
    app.link(&fake).await;
    for args in [
        json!({}),
        json!({ "page": "security" }),
        json!({ "page": "/settings/mail-accounts" }),
        json!({ "page": "https://evil.example/" }),
        json!({ "page": "//evil.example" }),
        json!({ "page": "mailAccounts", "address": "https://evil.example/" }),
        json!({ "page": "mailAccounts", "path": "/admin" }),
        json!(["mailAccounts"]),
    ] {
        let err = app
            .call("link_open_account_page", args.clone())
            .await
            .unwrap_err();
        assert_eq!(err.status, 400, "{args}");
    }
    assert!(app.browser.waited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_in_your_browser_reports_a_browser_that_did_not_open() {
    let fake = Fake::start().await;
    let app = App::new("account-pages-failed");
    app.link(&fake).await;
    app.browser.fail.store(true, Ordering::SeqCst);
    let view = app
        .call("link_open_account_page", json!({ "page": "signInMethods" }))
        .await
        .unwrap();
    assert_eq!(view["opened"], false);
    // The address to open by hand: the server's public address and the path.
    assert_eq!(
        view["address"],
        format!("{}/settings/sign-in-methods", fake.url)
    );
}

#[tokio::test]
async fn open_in_your_browser_needs_a_link_that_is_not_locked() {
    let fake = Fake::start().await;
    let app = App::new("account-pages-state");
    // Standalone: nothing to open.
    let err = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);

    app.link(&fake).await;
    // Unreachable: still linked, so the browser may still try.
    fake.lock().check_in_status = Some(503);
    assert_eq!(app.host.check_in().await, CheckIn::NotReached);
    assert_eq!(app.state().await["unreachable"], true);
    let view = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap();
    assert_eq!(view["opened"], true);

    // Locked by the administrator: refused, nothing opened.
    fake.lock().check_in_status = None;
    fake.set_verdict("locked:administrator");
    app.host.check_in().await;
    assert_eq!(app.state().await["state"], "locked");
    let opened = app.browser.waited.lock().unwrap().len();
    let err = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(app.browser.waited.lock().unwrap().len(), opened);
}

#[tokio::test]
async fn open_in_your_browser_stops_waiting_for_a_system_that_does_not_answer() {
    let fake = Fake::start().await;
    let app = App::new("account-pages-held");
    app.link(&fake).await;
    // The system shows a dialog of its own and does not return.
    app.browser.hold.store(true, Ordering::SeqCst);
    *app.browser.limit.lock().unwrap() = Some(Duration::from_millis(200));
    let _release = ReleaseBrowserOnDrop(app.browser.clone());
    let view = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap();
    // Not confirmed in time: shown as not opened, with the address to open
    // by hand (Your Browser Could Not Be Opened).
    assert_eq!(view["opened"], false);
    assert_eq!(
        view["address"],
        format!("{}/settings/mail-accounts", fake.url)
    );
    assert_eq!(app.browser.waited.lock().unwrap().len(), 1);
    // The app still answers other commands while that call is held.
    assert_eq!(app.state().await["state"], "linked");
    app.browser.release();
}

#[tokio::test]
async fn open_in_your_browser_is_refused_after_an_unlink_or_a_block() {
    let fake = Fake::start().await;
    let app = App::new("account-pages-unlinked");
    app.link(&fake).await;
    fake.set_verdict("locked:person_blocked");
    app.host.check_in().await;
    assert_eq!(app.state().await["state"], "locked");
    let err = app
        .call("link_open_account_page", json!({ "page": "signInMethods" }))
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.message.as_str()),
        (409, "This app is locked.")
    );

    fake.set_verdict("unlinked");
    assert_eq!(app.host.check_in().await, CheckIn::Reached);
    assert_eq!(app.state().await["state"], "standalone");
    let err = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.message.as_str()),
        (409, "This app is not linked to a WeMailIt server.")
    );
    assert!(app.browser.waited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn open_in_your_browser_is_paced_with_the_other_link_commands() {
    let fake = Fake::start().await;
    let app = App::with_pace(
        "account-pages-paced",
        Pace {
            burst: 2,
            every: Duration::from_secs(60),
        },
    );
    app.link(&fake).await; // one of the two
    app.call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap();
    let err = app
        .call("link_open_account_page", json!({ "page": "mailAccounts" }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 429);
    assert_eq!(app.browser.waited.lock().unwrap().len(), 1);
}
