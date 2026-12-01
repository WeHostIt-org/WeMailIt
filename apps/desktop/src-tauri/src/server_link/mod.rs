//! Linking the desktop app to a WeMailIt server (`docs/desktop-link.md`):
//! the app's side of the contract.
//!
//! - **Link** ([`LinkHost::start_link`], [`LinkHost::wait`]): ask the server
//!   for a link request, open its page in the system browser, show the code
//!   for the person to type there, poll every `pollSeconds` until it is
//!   linked, denied or expired. The device token goes into the operating
//!   system's secret store ([`DeviceTokenStore`]) and nowhere else: not in
//!   `server-link.json`, not in a log, never to the web layer.
//! - **Check in** ([`LinkHost::check_in`], [`LinkHost::run`]): at start and
//!   every `checkInSeconds`, with the device name, platform, app version and
//!   the number of mail accounts (a count only). The answer drives the state:
//!   `active`, `locked` (administrator, person blocked, sign in required),
//!   `unlinked` (back to standalone, the token forgotten, the mail kept).
//!   `401` locks at once ("This server no longer knows this app"); `429`
//!   waits `Retry-After`; anything else did not reach the server.
//! - **Lock** ([`crate::commands::MailHost::set_locked`]): while the effective
//!   state is locked, every mail, account and attachment command, the mail
//!   frame and background sync refuse in Rust. Only the `link_*` commands,
//!   `engine_info`, `startup_status` and the window commands answer.
//! - **Offline** (see [`offline`]): the time without a successful check-in is
//!   counted with a monotonic clock while the app runs and with the wall clock
//!   (forward only) for the time it was closed; setting the clock back never
//!   makes it smaller. From `offlineLimitSeconds - offlineWarningSeconds` the
//!   app counts down; at `offlineLimitSeconds` it locks until a check-in
//!   reaches the server.
//! - **Sign In Again** ([`LinkHost::start_sign_in_again`]): for a
//!   `sign_in_required` lock; collecting it replaces the token.
//!
//! The app never acts as a server and never relays mail; there is no unlink
//! here: only the server unlinks.

pub mod clock;
pub mod saved;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Url;
use wemailit_core::link_http::{parse_server_address, LinkAnswer, LinkHttp};
use wemailit_core::Secret;

use crate::commands::error::CommandError;
use crate::commands::MailHost;
use crate::secrets::DeviceTokenStore;
use clock::Clock;
use saved::{
    LockReason, Owner, Saved, SavedLink, UnlinkedNotice, Verdict, DEFAULT_CHECK_IN_SECONDS,
    DEFAULT_OFFLINE_LIMIT_SECONDS, DEFAULT_OFFLINE_WARNING_SECONDS,
};

/// Where the server's API is, below its address.
pub const API_PREFIX: &str = "/api/v1";

/// How long a link request is waited for after it should have expired, in
/// case this computer's clock is behind the server's.
const EXPIRY_GRACE: Duration = Duration::from_secs(30);

/// The longest a request is waited for, whatever the server says (10
/// minutes in the contract).
const MAX_REQUEST_LIFE: u64 = 15 * 60;

/// How often the offline time is counted while the app runs.
pub const TICK: Duration = Duration::from_secs(60);

/// What the app tells the server about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The computer's name (at most 64 characters).
    pub name: String,
    /// The operating system (at most 64 characters).
    pub platform: String,
    /// The app version (at most 32 characters).
    pub version: String,
}

impl DeviceInfo {
    /// This computer: its name from the environment (`COMPUTERNAME` on
    /// Windows, `HOSTNAME` elsewhere), the operating system family, and the
    /// app's version.
    pub fn this_computer() -> Self {
        let name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_default();
        let platform = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            other => other,
        };
        Self::new(&name, platform, wemailit_core::VERSION)
    }

    /// Cleans the three texts as the server reads them: trimmed, without
    /// control characters, cut to the server's limits, never empty.
    pub fn new(name: &str, platform: &str, version: &str) -> Self {
        fn clean(text: &str, max: usize, fallback: &str) -> String {
            let text: String = text
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .chars()
                .take(max)
                .collect();
            let text = text.trim().to_owned();
            if text.is_empty() {
                fallback.to_owned()
            } else {
                text
            }
        }
        Self {
            name: clean(name, 64, "WeMailIt Desktop"),
            platform: clean(platform, 64, "Unknown"),
            version: clean(version, 32, "0"),
        }
    }
}

/// Opens the server's page in the person's browser.
pub trait Browser: Send + Sync + std::fmt::Debug + 'static {
    /// Opens `url`; whether it was handed to the browser.
    fn open(&self, url: &Url) -> bool;
}

/// The system browser ([`crate::links::open_server_page`]).
#[derive(Debug, Default)]
pub struct SystemBrowser;

impl Browser for SystemBrowser {
    fn open(&self, url: &Url) -> bool {
        crate::links::open_server_page(url, cfg!(debug_assertions))
    }
}

/// What a [`LinkHost`] is made of.
#[derive(Debug)]
pub struct LinkConfig {
    /// The HTTPS client.
    pub http: LinkHttp,
    /// The secret store of the device token; `None` when the engine did not
    /// start (nothing can be linked then).
    pub tokens: Option<Arc<dyn DeviceTokenStore>>,
    /// `server-link.json`; `None`: kept in memory only.
    pub file: Option<PathBuf>,
    /// The clocks.
    pub clock: Arc<dyn Clock>,
    /// The mail commands, locked and unlocked from here.
    pub mail: MailHost,
    /// The browser.
    pub browser: Arc<dyn Browser>,
    /// What the app says about itself.
    pub device: DeviceInfo,
    /// One second of the server's `pollSeconds` and `Retry-After` (tests make
    /// it shorter).
    pub poll_unit: Duration,
}

impl LinkConfig {
    /// The app's configuration: the platform's TLS, the desktop connect
    /// policy, `http://` to this computer only in debug builds, the system
    /// clock and browser.
    pub fn app(
        mail: MailHost,
        tokens: Option<Arc<dyn DeviceTokenStore>>,
        file: Option<PathBuf>,
    ) -> Self {
        let mut http = LinkHttp::new(wemailit_core::ConnectPolicy::desktop());
        if cfg!(debug_assertions) {
            http = http.allow_plain_loopback();
        }
        Self {
            http,
            tokens,
            file,
            clock: Arc::new(clock::SystemClock::new()),
            mail,
            browser: Arc::new(SystemBrowser),
            device: DeviceInfo::this_computer(),
            poll_unit: Duration::from_secs(1),
        }
    }
}

/// Which flow a request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowKind {
    /// Link (or link again after the server forgot the app).
    Link,
    /// Sign In Again.
    SignIn,
}

/// A request waiting for the browser.
#[derive(Debug, Clone)]
struct Pending {
    kind: FlowKind,
    server: Url,
    request_id: String,
    poll_token: Secret,
    code: String,
    expires_at: i64,
    poll_seconds: u64,
    browser: Url,
    /// The monotonic time after which it is given up.
    give_up: Duration,
    generation: u64,
}

/// What changes while the app runs.
#[derive(Debug)]
struct Live {
    saved: Saved,
    last_tick_mono: Duration,
    last_tick_wall: i64,
    /// The last check-in did not reach the server.
    unreachable: bool,
    pending: Option<Pending>,
}

#[derive(Debug)]
struct Inner {
    http: LinkHttp,
    tokens: Option<Arc<dyn DeviceTokenStore>>,
    file: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    mail: MailHost,
    browser: Arc<dyn Browser>,
    device: DeviceInfo,
    poll_unit: Duration,
    live: Mutex<Live>,
    /// One check-in at a time.
    checking: tokio::sync::Mutex<()>,
    /// One waiter at a time.
    waiting: tokio::sync::Mutex<()>,
    /// Wakes a waiter (Cancel, a new request).
    wake: tokio::sync::Notify,
    generation: AtomicU64,
}

/// The app's link to a WeMailIt server (see the module docs). Cheap to clone.
#[derive(Debug, Clone)]
pub struct LinkHost {
    inner: Arc<Inner>,
}

/// How a check-in went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckIn {
    /// Not linked: nothing to do.
    NotLinked,
    /// The server answered `200`.
    Reached,
    /// `401`: the server no longer knows the token (locked at once).
    Forgotten,
    /// `429`: try again after this many seconds.
    RateLimited(u64),
    /// No usable answer.
    NotReached,
}

/// How waiting for a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitOutcome {
    /// Linked (or signed in again).
    Linked,
    /// Cancelled in the browser, by five wrong codes, or refused.
    Denied,
    /// Too late; start again.
    Expired,
    /// Cancelled in the app, or replaced by a new request.
    Cancelled,
}

// ---------------------------------------------------------------------------
// The views the commands return
// ---------------------------------------------------------------------------

/// `link_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStateView {
    /// `standalone`, `linked` or `locked`.
    pub state: &'static str,
    /// The server address, while linked or locked.
    pub server: Option<String>,
    /// Who the app is linked for.
    pub person: Option<Owner>,
    /// When it was linked (Unix seconds).
    pub linked_at: Option<i64>,
    /// The server's time of the last check-in that reached it.
    pub last_check_in: Option<i64>,
    /// The last check-in did not reach the server.
    pub unreachable: bool,
    /// While linked, from the warning time on: the countdown.
    pub offline: Option<OfflineView>,
    /// While locked: why.
    pub lock: Option<LockView>,
    /// The last unlink by a server (while standalone).
    pub unlinked: Option<UnlinkedNotice>,
    /// A request waiting for the browser.
    pub pending: Option<PendingView>,
}

/// The countdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineView {
    /// Seconds until the app locks.
    pub seconds_left: u64,
    /// When that is, by this computer's clock.
    pub lock_at: i64,
    /// The whole offline limit (for "7 days without the server").
    pub limit_seconds: u64,
}

/// Every `LockView::reason`.
pub const LOCK_REASONS: &[&str] = &[
    "administrator",
    "person_blocked",
    "sign_in_required",
    "offline",
    "unknown_to_server",
];

/// Why the app is locked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockView {
    /// `administrator`, `person_blocked`, `sign_in_required`, `offline` or
    /// `unknown_to_server`.
    pub reason: &'static str,
    /// The administrator address the server gave.
    pub administrator_contact: Option<String>,
}

/// A request waiting for the browser (no secret: the code is shown on
/// screen; the poll token stays in Rust).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingView {
    /// `link` or `sign_in`.
    pub kind: FlowKind,
    /// The server.
    pub server: String,
    /// The code to type in the browser (`XXX-XXX`).
    pub code: String,
    /// The page opened in the browser.
    pub browser_address: String,
    /// When the request stops working (the server's clock).
    pub expires_at: i64,
}

impl From<&Pending> for PendingView {
    fn from(p: &Pending) -> Self {
        Self {
            kind: p.kind,
            server: origin(&p.server),
            code: p.code.clone(),
            browser_address: p.browser.to_string(),
            expires_at: p.expires_at,
        }
    }
}

/// A server address as shown and stored: `https://host[:port]`, no trailing
/// slash. Only for addresses that are an origin already
/// (`parse_server_address`).
pub fn origin(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

// ---------------------------------------------------------------------------
// Offline time
// ---------------------------------------------------------------------------

/// Counting the time without a successful check-in.
///
/// While the app runs, each tick adds the larger of the monotonic time and
/// the wall-clock time that passed since the last tick (a wall clock set back
/// adds nothing; a computer that slept is counted by the wall clock). At
/// start, the wall-clock time since the saved checkpoint is added when it is
/// positive (the time the app was closed); a clock set back while it was
/// closed adds nothing. The count never goes down until a check-in reaches the
/// server.
pub mod offline {
    use std::time::Duration;

    /// Seconds to add for one tick.
    pub fn tick_seconds(mono_delta: Duration, wall_delta: i64) -> u64 {
        let wall = u64::try_from(wall_delta.max(0)).unwrap_or(0);
        mono_delta.as_secs().max(wall)
    }
}

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The server's times, kept within sensible bounds.
fn bounded(value: Option<u64>, default: u64, min: u64, max: u64) -> u64 {
    value.unwrap_or(default).clamp(min, max)
}

fn not_running() -> CommandError {
    CommandError::engine_not_running()
}

fn unreachable_error(server: &str) -> CommandError {
    CommandError::server_unreachable(&format!(
        "WeMailIt could not reach {server}. Check the address and this computer's connection, \
         then try again."
    ))
}

fn unexpected_error(server: &str) -> CommandError {
    CommandError::server_unreachable(&format!(
        "{server} did not answer like a WeMailIt server. Check the address with your \
         administrator."
    ))
}

impl LinkHost {
    /// Opens the link: reads `server-link.json` and the secret store, counts
    /// the time the app was closed, and locks or unlocks the mail.
    ///
    /// A device token in the secret store means the app is linked, whatever
    /// the file says (it may be missing or damaged): the link is then recovered
    /// as locked until a check-in reaches the server.
    pub fn open(config: LinkConfig) -> Self {
        let loaded = config
            .file
            .as_deref()
            .map_or(saved::Loaded::Missing, saved::load);
        let token = config
            .tokens
            .as_ref()
            .map(|t| t.device_token())
            .transpose()
            .ok()
            .flatten()
            .flatten();
        let now_wall = config.clock.wall();
        let mut saved = match loaded {
            saved::Loaded::Read(saved) => *saved,
            saved::Loaded::Missing | saved::Loaded::Unreadable => Saved::default(),
        };
        if let Some(stored) = &token {
            let same = saved
                .link
                .as_ref()
                .is_some_and(|l| l.server == stored.server);
            if !same {
                tracing::warn!(
                    code = "link_recovered",
                    "a device token without its saved link: locked until the server is reached"
                );
                saved.link = Some(SavedLink {
                    server: stored.server.clone(),
                    device_id: String::new(),
                    person: None,
                    linked_at: now_wall,
                    last_check_in: None,
                    verdict: Verdict::Active,
                    administrator_contact: None,
                    check_in_seconds: DEFAULT_CHECK_IN_SECONDS,
                    offline_limit_seconds: DEFAULT_OFFLINE_LIMIT_SECONDS,
                    offline_warning_seconds: DEFAULT_OFFLINE_WARNING_SECONDS,
                    offline_seconds: DEFAULT_OFFLINE_LIMIT_SECONDS,
                    checkpoint_wall: now_wall,
                });
            }
        }
        let host = Self {
            inner: Arc::new(Inner {
                http: config.http,
                tokens: config.tokens,
                file: config.file,
                clock: config.clock.clone(),
                mail: config.mail,
                browser: config.browser,
                device: config.device,
                poll_unit: config.poll_unit,
                live: Mutex::new(Live {
                    last_tick_mono: config.clock.monotonic(),
                    last_tick_wall: saved.link.as_ref().map_or(now_wall, |l| l.checkpoint_wall),
                    saved,
                    unreachable: false,
                    pending: None,
                }),
                checking: tokio::sync::Mutex::new(()),
                waiting: tokio::sync::Mutex::new(()),
                wake: tokio::sync::Notify::new(),
                generation: AtomicU64::new(0),
            }),
        };
        // The time the app was closed (wall clock, forward only).
        host.tick();
        host
    }

    /// Counts the offline time since the last tick, saves it and locks or
    /// unlocks the mail.
    pub fn tick(&self) {
        let mono = self.inner.clock.monotonic();
        let wall = self.inner.clock.wall();
        let to_save = {
            let mut live = lock(&self.inner.live);
            let mono_delta = mono.saturating_sub(live.last_tick_mono);
            let wall_delta = wall - live.last_tick_wall;
            live.last_tick_mono = mono;
            live.last_tick_wall = wall;
            let add = offline::tick_seconds(mono_delta, wall_delta);
            if let Some(link) = live.saved.link.as_mut() {
                link.offline_seconds = link.offline_seconds.saturating_add(add);
                link.checkpoint_wall = wall;
            }
            live.saved.link.is_some().then(|| live.saved.clone())
        };
        if let Some(saved) = to_save {
            self.save(&saved);
        }
        self.apply_gate();
    }

    fn save(&self, saved: &Saved) {
        if let Some(path) = &self.inner.file {
            if saved::store(path, saved).is_err() {
                tracing::warn!(
                    code = "link_file_not_saved",
                    "the WeMailIt server link could not be saved"
                );
            }
        }
    }

    /// Locks or unlocks the mail commands to match the state.
    fn apply_gate(&self) {
        let locked = self.state().state == "locked";
        self.inner.mail.set_locked(locked);
    }

    /// The state for the UI (without counting time first; see [`Self::tick`]).
    pub fn state(&self) -> LinkStateView {
        let live = lock(&self.inner.live);
        let now = self.inner.clock.wall();
        let pending = live.pending.as_ref().map(PendingView::from);
        let Some(link) = &live.saved.link else {
            return LinkStateView {
                state: "standalone",
                server: None,
                person: None,
                linked_at: None,
                last_check_in: None,
                unreachable: false,
                offline: None,
                lock: None,
                unlinked: live.saved.unlinked.clone(),
                pending,
            };
        };
        let reason = match link.verdict {
            Verdict::Locked { reason } => Some(match reason {
                LockReason::Administrator => "administrator",
                LockReason::PersonBlocked => "person_blocked",
                LockReason::SignInRequired => "sign_in_required",
            }),
            Verdict::Forgotten => Some("unknown_to_server"),
            Verdict::Active if link.offline_seconds >= link.offline_limit_seconds => {
                Some("offline")
            }
            Verdict::Active => None,
        };
        let warning_from = link
            .offline_limit_seconds
            .saturating_sub(link.offline_warning_seconds);
        // From the warning time on, and on the offline lock screen (which names the
        // limit the server set).
        let counting = reason.is_none() || reason == Some("offline");
        let offline = (counting && link.offline_seconds >= warning_from).then(|| {
            let left = link
                .offline_limit_seconds
                .saturating_sub(link.offline_seconds);
            OfflineView {
                seconds_left: left,
                lock_at: now.saturating_add(i64::try_from(left).unwrap_or(i64::MAX)),
                limit_seconds: link.offline_limit_seconds,
            }
        });
        LinkStateView {
            state: if reason.is_some() { "locked" } else { "linked" },
            server: Some(link.server.clone()),
            person: link.person.clone(),
            linked_at: Some(link.linked_at),
            last_check_in: link.last_check_in,
            unreachable: live.unreachable,
            offline,
            lock: reason.map(|reason| LockView {
                reason,
                administrator_contact: if reason == "offline" {
                    None
                } else {
                    link.administrator_contact.clone()
                },
            }),
            unlinked: None,
            pending,
        }
    }

    /// The check-in interval in use (the server's, or the default).
    pub fn check_in_interval(&self) -> Duration {
        let live = lock(&self.inner.live);
        Duration::from_secs(
            live.saved
                .link
                .as_ref()
                .map_or(DEFAULT_CHECK_IN_SECONDS, |l| l.check_in_seconds),
        )
    }

    fn update(&self, change: impl FnOnce(&mut Live)) {
        let saved = {
            let mut live = lock(&self.inner.live);
            change(&mut live);
            live.saved.clone()
        };
        self.save(&saved);
        self.apply_gate();
    }

    async fn read_token(&self) -> Result<Option<crate::secrets::StoredDeviceToken>, ()> {
        let Some(tokens) = self.inner.tokens.clone() else {
            return Err(());
        };
        tokio::task::spawn_blocking(move || tokens.device_token())
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
    }

    async fn post(
        &self,
        server: &Url,
        path: &str,
        bearer: Option<&Secret>,
        body: &Value,
    ) -> Result<LinkAnswer, wemailit_core::link_http::LinkHttpError> {
        let body = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
        self.inner
            .http
            .post_json(server, &format!("{API_PREFIX}{path}"), bearer, &body)
            .await
    }

    /// Checks in now (see the module docs) and acts on the answer.
    pub async fn check_in(&self) -> CheckIn {
        let _one = self.inner.checking.lock().await;
        self.tick();
        let server = {
            let live = lock(&self.inner.live);
            match &live.saved.link {
                Some(link) => link.server.clone(),
                None => return CheckIn::NotLinked,
            }
        };
        let Ok(server_url) = Url::parse(&server) else {
            return CheckIn::NotReached;
        };
        let token = match self.read_token().await {
            Ok(Some(stored)) if stored.server == server => stored.token,
            // The token is gone: the server cannot be asked; the app is
            // locked like a token the server no longer knows.
            Ok(_) => {
                self.forget();
                return CheckIn::Forgotten;
            }
            Err(()) => {
                self.update(|live| live.unreachable = true);
                return CheckIn::NotReached;
            }
        };
        let accounts = self.inner.mail.account_count().await;
        let device = &self.inner.device;
        let mut body = json!({
            "deviceName": device.name,
            "platform": device.platform,
            "appVersion": device.version,
        });
        if let Some(count) = accounts {
            body["mailAccounts"] = json!(count.min(1000));
        }
        let answer = self
            .post(&server_url, "/device/check-in", Some(&token), &body)
            .await;
        drop(token);
        match answer {
            Ok(a) if a.status == 200 => {
                if let Ok(answer) = serde_json::from_slice::<CheckInAnswer>(&a.body) {
                    self.apply_check_in(&server, answer).await;
                    CheckIn::Reached
                } else {
                    self.update(|live| live.unreachable = true);
                    CheckIn::NotReached
                }
            }
            Ok(a) if a.status == 401 => {
                self.forget();
                CheckIn::Forgotten
            }
            Ok(a) if a.status == 429 => {
                self.update(|live| live.unreachable = true);
                CheckIn::RateLimited(a.retry_after.unwrap_or(60).clamp(1, 3600))
            }
            Ok(_) | Err(_) => {
                self.update(|live| live.unreachable = true);
                CheckIn::NotReached
            }
        }
    }

    /// `401`, or no token: locked until linked again.
    fn forget(&self) {
        tracing::warn!(
            code = "link_forgotten",
            "the WeMailIt server no longer knows this app: locked"
        );
        self.update(|live| {
            live.unreachable = false;
            if let Some(link) = live.saved.link.as_mut() {
                link.verdict = Verdict::Forgotten;
            }
        });
    }

    async fn apply_check_in(&self, server: &str, answer: CheckInAnswer) {
        let now = self.inner.clock.wall();
        if answer.status == "unlinked" {
            // Back to standalone: the mail and the accounts stay; the server
            // and the token are forgotten.
            if let Some(tokens) = self.inner.tokens.clone() {
                let deleted = tokio::task::spawn_blocking(move || tokens.delete_device_token())
                    .await
                    .is_ok_and(|r| r.is_ok());
                if !deleted {
                    // Asked again at the next start: the server answers
                    // `unlinked` again.
                    tracing::warn!(
                        code = "device_token_not_removed",
                        "the device token could not be removed after an unlink"
                    );
                }
            }
            tracing::info!(
                code = "link_unlinked",
                "the WeMailIt server unlinked this app"
            );
            self.update(|live| {
                live.saved.link = None;
                live.saved.unlinked = Some(UnlinkedNotice {
                    server: server.to_owned(),
                    at: now,
                });
                live.unreachable = false;
                live.pending = None;
            });
            return;
        }
        let verdict = match (answer.status.as_str(), answer.reason.as_deref()) {
            ("active", _) => Verdict::Active,
            ("locked", Some("person_blocked")) => Verdict::Locked {
                reason: LockReason::PersonBlocked,
            },
            ("locked", Some("sign_in_required")) => Verdict::Locked {
                reason: LockReason::SignInRequired,
            },
            // A lock whose reason this version does not know is still a lock.
            _ => Verdict::Locked {
                reason: LockReason::Administrator,
            },
        };
        let limit = bounded(
            answer.offline_limit_seconds,
            DEFAULT_OFFLINE_LIMIT_SECONDS,
            3600,
            90 * 24 * 3600,
        );
        self.update(|live| {
            live.unreachable = false;
            let Some(link) = live.saved.link.as_mut() else {
                return;
            };
            link.verdict = verdict;
            link.offline_seconds = 0;
            link.checkpoint_wall = now;
            link.last_check_in = Some(answer.server_time.unwrap_or(now));
            if let Some(id) = answer.device_id.filter(|id| !id.is_empty()) {
                link.device_id = id;
            }
            if let Some(person) = answer.person {
                link.person = Some(person);
            }
            link.administrator_contact = if verdict == Verdict::Active {
                None
            } else {
                answer.administrator_contact
            };
            link.check_in_seconds =
                bounded(answer.check_in_seconds, DEFAULT_CHECK_IN_SECONDS, 60, 3600);
            link.offline_limit_seconds = limit;
            link.offline_warning_seconds = bounded(
                answer.offline_warning_seconds,
                DEFAULT_OFFLINE_WARNING_SECONDS,
                0,
                limit,
            );
        });
    }

    // -----------------------------------------------------------------------
    // Linking
    // -----------------------------------------------------------------------

    /// Reads a typed server address as it will be used.
    ///
    /// # Errors
    ///
    /// `422 validation_failed` on `serverAddress`.
    pub fn check_address(&self, typed: &str) -> Result<Url, CommandError> {
        parse_server_address(typed, self.inner.http.plain_loopback_allowed())
            .map_err(|p| CommandError::problem("serverAddress", "invalid", p.message()))
    }

    /// Link (or link again to the same server after it forgot this app): asks
    /// the server for a request, opens its page in the browser and returns
    /// what to show.
    ///
    /// # Errors
    ///
    /// `409 conflict` while linked ("only your administrator can unlink"),
    /// `422` for the address, `429` from the server, `502
    /// server_unreachable`, `500` when the engine is not running.
    pub async fn start_link(&self, typed: &str) -> Result<PendingView, CommandError> {
        let server = self.check_address(typed)?;
        if self.inner.tokens.is_none() {
            return Err(not_running());
        }
        {
            let live = lock(&self.inner.live);
            if let Some(link) = &live.saved.link {
                if link.verdict != Verdict::Forgotten {
                    return Err(CommandError::conflict(
                        "This app is linked. Only your administrator can unlink it.",
                    ));
                }
                if link.server != origin(&server) {
                    return Err(CommandError::conflict(
                        "This app can only be linked again to the server it was linked to.",
                    ));
                }
            }
        }
        let device = &self.inner.device;
        let body = json!({
            "deviceName": device.name,
            "platform": device.platform,
            "appVersion": device.version,
        });
        let answer = self.post(&server, "/device-links", None, &body).await;
        self.begin(FlowKind::Link, server, answer)
    }

    /// Sign In Again, for a `sign_in_required` lock.
    ///
    /// # Errors
    ///
    /// `409 conflict` when the app does not need it (or the server says so),
    /// `429`, `502`, `500`.
    pub async fn start_sign_in_again(&self) -> Result<PendingView, CommandError> {
        let server = {
            let live = lock(&self.inner.live);
            match &live.saved.link {
                Some(SavedLink {
                    server,
                    verdict:
                        Verdict::Locked {
                            reason: LockReason::SignInRequired,
                        },
                    ..
                }) => server.clone(),
                _ => {
                    return Err(CommandError::conflict(
                        "This app does not need to sign in again.",
                    ))
                }
            }
        };
        let server_url = Url::parse(&server).map_err(|_| CommandError::internal())?;
        let token = match self.read_token().await {
            Ok(Some(stored)) if stored.server == server => stored.token,
            Ok(_) => {
                self.forget();
                return Err(CommandError::conflict(
                    "This server no longer knows this app. Link it again.",
                ));
            }
            Err(()) => return Err(CommandError::internal()),
        };
        let answer = self
            .post(
                &server_url,
                "/device/sign-in-requests",
                Some(&token),
                &json!({}),
            )
            .await;
        drop(token);
        if matches!(&answer, Ok(a) if a.status == 401) {
            self.forget();
            return Err(CommandError::conflict(
                "This server no longer knows this app. Link it again.",
            ));
        }
        if matches!(&answer, Ok(a) if a.status == 409) {
            // The server's view wins: ask it what to show.
            let _ = self.check_in().await;
            return Err(CommandError::conflict(
                "This app does not need to sign in again.",
            ));
        }
        self.begin(FlowKind::SignIn, server_url, answer)
    }

    /// Reads the server's answer to a new request and keeps the request.
    fn begin(
        &self,
        kind: FlowKind,
        server: Url,
        answer: Result<LinkAnswer, wemailit_core::link_http::LinkHttpError>,
    ) -> Result<PendingView, CommandError> {
        let shown = origin(&server);
        let answer = answer.map_err(|_| unreachable_error(&shown))?;
        match answer.status {
            201 => {}
            429 => return Err(CommandError::rate_limited(answer.retry_after.unwrap_or(60))),
            422 => {
                return Err(CommandError::problem(
                    "serverAddress",
                    "refused",
                    "The server did not accept this app's details. Ask your administrator.",
                ))
            }
            _ => return Err(unexpected_error(&shown)),
        }
        let created: CreatedAnswer =
            serde_json::from_slice(&answer.body).map_err(|_| unexpected_error(&shown))?;
        let request_ok = !created.request_id.is_empty()
            && created.request_id.len() <= 128
            && created
                .request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        let code_ok = (1..=16).contains(&created.code.len())
            && created
                .code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let token_ok = (1..=512).contains(&created.poll_token.len())
            && !created.poll_token.chars().any(char::is_control);
        if !request_ok || !code_ok || !token_ok {
            return Err(unexpected_error(&shown));
        }
        // The page must be on the server itself.
        let browser = server
            .join(&created.link_path)
            .ok()
            .filter(|u| {
                u.origin() == server.origin()
                    && u.username().is_empty()
                    && u.password().is_none()
                    && created.link_path.starts_with('/')
                    && !created.link_path.starts_with("//")
            })
            .ok_or_else(|| unexpected_error(&shown))?;
        let now_wall = self.inner.clock.wall();
        let life = u64::try_from(created.expires_at.saturating_sub(now_wall))
            .unwrap_or(0)
            .min(MAX_REQUEST_LIFE);
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let pending = Pending {
            kind,
            server,
            request_id: created.request_id,
            poll_token: Secret::new(created.poll_token),
            code: created.code,
            expires_at: created.expires_at,
            poll_seconds: created.poll_seconds.unwrap_or(3).clamp(1, 30),
            browser,
            give_up: self.inner.clock.monotonic() + Duration::from_secs(life) + EXPIRY_GRACE,
            generation,
        };
        let view = PendingView::from(&pending);
        let opened = self.inner.browser.open(&pending.browser);
        if !opened {
            tracing::warn!(
                code = "link_browser_not_opened",
                "the browser could not be opened"
            );
        }
        lock(&self.inner.live).pending = Some(pending);
        // A waiter of an older request stops.
        self.inner.wake.notify_waiters();
        Ok(view)
    }

    /// Opens the request's page in the browser again.
    ///
    /// # Errors
    ///
    /// `409 conflict` without a request.
    pub fn open_browser_again(&self) -> Result<(), CommandError> {
        let url = lock(&self.inner.live)
            .pending
            .as_ref()
            .map(|p| p.browser.clone())
            .ok_or_else(|| CommandError::conflict("Nothing is waiting for the browser."))?;
        self.inner.browser.open(&url);
        Ok(())
    }

    /// Cancels the request in the app (the server's request then expires).
    pub fn cancel(&self) {
        lock(&self.inner.live).pending = None;
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.wake.notify_waiters();
    }

    /// Polls the request every `pollSeconds` until it is linked, denied,
    /// expired, or cancelled in the app.
    ///
    /// # Errors
    ///
    /// `409 conflict` without a request; `500` when the token cannot be
    /// stored (nothing is linked on this computer then).
    pub async fn wait(&self) -> Result<WaitOutcome, CommandError> {
        let _one = self.inner.waiting.lock().await;
        let first = lock(&self.inner.live)
            .pending
            .as_ref()
            .map(|p| p.generation)
            .ok_or_else(|| CommandError::conflict("Nothing is waiting for the browser."))?;
        loop {
            let Some(pending) = lock(&self.inner.live)
                .pending
                .clone()
                .filter(|p| p.generation == first)
            else {
                return Ok(WaitOutcome::Cancelled);
            };
            if self.inner.clock.monotonic() > pending.give_up {
                self.clear_pending(first);
                return Ok(WaitOutcome::Expired);
            }
            let answer = self
                .post(
                    &pending.server,
                    &format!("/device-links/{}/poll", pending.request_id),
                    None,
                    &json!({ "pollToken": pending.poll_token.expose() }),
                )
                .await;
            let mut pause = pending.poll_seconds;
            match answer {
                // An answer that cannot be read: poll again.
                Ok(a) if a.status == 200 => {
                    if let Ok(poll) = serde_json::from_slice::<PollAnswer>(&a.body) {
                        match poll.status.as_str() {
                            "waiting" => {}
                            "denied" => {
                                self.clear_pending(first);
                                return Ok(WaitOutcome::Denied);
                            }
                            "linked" => return self.finish(&pending, poll).await,
                            _ => {
                                self.clear_pending(first);
                                return Ok(WaitOutcome::Expired);
                            }
                        }
                    }
                }
                // A wrong or forgotten request reads as unknown.
                Ok(a) if a.status == 404 => {
                    self.clear_pending(first);
                    return Ok(WaitOutcome::Expired);
                }
                Ok(a) if a.status == 429 => pause = a.retry_after.unwrap_or(pause).clamp(1, 120),
                // Not reached: try again until the request expires.
                Ok(_) | Err(_) => {}
            }
            let pause = self.inner.poll_unit * u32::try_from(pause).unwrap_or(30);
            let _ = tokio::time::timeout(pause, self.inner.wake.notified()).await;
        }
    }

    fn clear_pending(&self, generation: u64) {
        let mut live = lock(&self.inner.live);
        if live
            .pending
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            live.pending = None;
        }
    }

    /// Linked: keep the token in the secret store, the link in the file, then
    /// check in.
    async fn finish(
        &self,
        pending: &Pending,
        poll: PollAnswer,
    ) -> Result<WaitOutcome, CommandError> {
        self.clear_pending(pending.generation);
        let token = poll
            .device_token
            .filter(|t| (1..=512).contains(&t.len()) && !t.chars().any(char::is_control))
            .ok_or_else(|| unexpected_error(&origin(&pending.server)))?;
        let tokens = self.inner.tokens.clone().ok_or_else(not_running)?;
        let server = origin(&pending.server);
        let token = Secret::new(token);
        let for_store = server.clone();
        let stored =
            tokio::task::spawn_blocking(move || tokens.set_device_token(&for_store, token))
                .await
                .map_err(|_| CommandError::internal())?;
        if stored.is_err() {
            tracing::error!(
                code = "device_token_not_stored",
                "the device token could not be stored; the app stays as it was"
            );
            return Err(CommandError::new(
                500,
                crate::commands::error::ErrorCode::Internal,
                "WeMailIt could not keep the link in Windows Credential Manager. Nothing was \
                 changed on this computer; ask your administrator to remove the new device.",
            ));
        }
        let now = self.inner.clock.wall();
        let limit = bounded(
            poll.offline_limit_seconds,
            DEFAULT_OFFLINE_LIMIT_SECONDS,
            3600,
            90 * 24 * 3600,
        );
        let check_in = bounded(poll.check_in_seconds, DEFAULT_CHECK_IN_SECONDS, 60, 3600);
        let kind = pending.kind;
        self.update(|live| {
            live.unreachable = false;
            let keep = live.saved.link.take().filter(|_| kind == FlowKind::SignIn);
            let (linked_at, person, contact) = keep.map_or((now, None, None), |l| {
                (l.linked_at, l.person, l.administrator_contact)
            });
            live.saved.link = Some(SavedLink {
                server: server.clone(),
                device_id: poll.device_id.unwrap_or_default(),
                person: poll.person.or(person),
                linked_at,
                last_check_in: Some(now),
                verdict: if kind == FlowKind::SignIn {
                    // Until the check-in below says otherwise.
                    Verdict::Locked {
                        reason: LockReason::SignInRequired,
                    }
                } else {
                    Verdict::Active
                },
                administrator_contact: contact,
                check_in_seconds: check_in,
                offline_limit_seconds: limit,
                offline_warning_seconds: DEFAULT_OFFLINE_WARNING_SECONDS.min(limit),
                offline_seconds: 0,
                checkpoint_wall: now,
            });
            live.saved.unlinked = None;
        });
        tracing::info!(code = "link_linked", "linked to a WeMailIt server");
        let _ = self.check_in().await;
        Ok(WaitOutcome::Linked)
    }

    /// Checks in at start and every `checkInSeconds`, counting offline time
    /// every [`TICK`]. Runs until the app exits.
    pub async fn run(self) {
        loop {
            let wait = match self.check_in().await {
                CheckIn::RateLimited(seconds) => Duration::from_secs(seconds),
                _ => self.check_in_interval(),
            };
            let mut left = wait;
            while !left.is_zero() {
                let step = left.min(TICK);
                tokio::time::sleep(step).await;
                left = left.saturating_sub(step);
                self.tick();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The server's answers (read leniently: unknown fields are ignored)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedAnswer {
    request_id: String,
    poll_token: String,
    code: String,
    expires_at: i64,
    link_path: String,
    poll_seconds: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollAnswer {
    status: String,
    device_token: Option<String>,
    device_id: Option<String>,
    person: Option<Owner>,
    check_in_seconds: Option<u64>,
    offline_limit_seconds: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckInAnswer {
    status: String,
    reason: Option<String>,
    device_id: Option<String>,
    person: Option<Owner>,
    administrator_contact: Option<String>,
    server_time: Option<i64>,
    check_in_seconds: Option<u64>,
    offline_limit_seconds: Option<u64>,
    offline_warning_seconds: Option<u64>,
}
