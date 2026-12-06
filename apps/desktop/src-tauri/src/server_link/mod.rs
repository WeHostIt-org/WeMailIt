//! Linking the desktop app to a WeMailIt server (`docs/desktop-link.md`):
//! the app's side of the contract.
//!
//! - **Link** ([`LinkHost::start_link`], [`LinkHost::wait`]): the person
//!   confirms the server in a native dialog ([`LinkConfirm`]), then the app
//!   asks the server for a link request, opens its page in the system
//!   browser, shows the code for the person to type there, and polls every
//!   `pollSeconds` (in a task of its own) until it is linked, denied or
//!   expired. The device token goes into the operating system's secret store
//!   ([`DeviceTokenStore`]) and nowhere else: not in `server-link.json`, not
//!   in a log, never to the web layer.
//! - **Check in** ([`LinkHost::check_in`], [`LinkHost::run`]): at start and
//!   every `checkInSeconds`, with the device name, platform, app version and
//!   the number of mail accounts (a count only). The answer drives the state:
//!   `active`, `locked` (administrator, person blocked, sign in required),
//!   `unlinked` (back to standalone, the token forgotten, the mail kept).
//!   `401 unauthenticated` means the server no longer knows this app; `429`
//!   waits `Retry-After`; `503 server_busy` means the server is there but
//!   busy for a moment (`busy`, not `unreachable`; nothing else changes) and
//!   also waits `Retry-After`; anything else did not reach the server.
//! - **Lock** ([`crate::commands::MailHost::set_locked`]): while the effective
//!   state is locked, every mail, account and attachment command, the mail
//!   frame and background sync refuse in Rust, and the window is told at once
//!   ([`LinkEvents`]). Only the `link_*` commands, `engine_info`,
//!   `startup_status` and the window commands answer.
//! - **Offline** (see [`offline`]): the time without a successful check-in is
//!   counted with a monotonic clock while the app runs and with the wall clock
//!   (forward only) for the time it was closed; setting the clock back never
//!   makes it smaller. From `offlineLimitSeconds - offlineWarningSeconds` the
//!   app counts down; at `offlineLimitSeconds` it locks until a check-in
//!   reaches the server.
//! - **Sign In Again** ([`LinkHost::start_sign_in_again`]): for a
//!   `sign_in_required` lock; collecting it replaces the token.
//! - **What is believed at start** ([`LinkHost::open`], `decide`):
//!   `server-link.json` only when its keyed check passes and its epoch is the
//!   seal entry's; while the seal entry holds a guard, the guard is the
//!   anchor whatever the file says ([`saved::SealState`]). An unlink counts
//!   only when the seal entry records it. A device token without a believed
//!   link means linked and locked until a check-in succeeds; so does a secret
//!   store that cannot be read. A token that is gone never lifts an
//!   administrator's or a blocked person's lock, and Link Again is offered
//!   only to a server something trusted vouches for.
//!
//! The app never acts as a server and never relays mail; there is no unlink
//! here: only the server unlinks.

mod account_pages;
pub mod clock;
mod flow;
pub mod saved;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::Url;
use wemailit_core::link_http::{LinkAnswer, LinkHttp};
use wemailit_core::Secret;

use crate::commands::error::CommandError;
use crate::commands::MailHost;
use crate::links::OutsideLimiter;
use crate::secrets::{DeviceTokenStore, LinkSeal};
use clock::Clock;
use saved::{
    LockReason, Owner, Saved, SavedLink, SealState, UnlinkedNotice, Verdict, CHECK_IN_BOUNDS,
    DEFAULT_CHECK_IN_SECONDS, DEFAULT_OFFLINE_LIMIT_SECONDS, DEFAULT_OFFLINE_WARNING_SECONDS,
    OFFLINE_LIMIT_BOUNDS,
};

pub use account_pages::{AccountPage, AccountPageView};
pub use flow::{FlowKind, NativeLinkConfirm, PendingView, WaitOutcome};

/// Where the server's API is, below its address.
pub const API_PREFIX: &str = "/api/v1";

/// How often the offline time is counted while the app runs.
pub const TICK: Duration = Duration::from_secs(60);

/// What the app tells the server about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The computer's name (at most 64 characters).
    pub name: String,
    /// The operating system and its major version, such as `Windows 11` (at
    /// most 64 characters).
    pub platform: String,
    /// The app version (at most 32 characters).
    pub version: String,
}

impl DeviceInfo {
    /// This computer: its name from the environment (`COMPUTERNAME` on
    /// Windows, `HOSTNAME` elsewhere), the operating system with its major
    /// version only ([`platform_name`]), and the app's version.
    pub fn this_computer() -> Self {
        let name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_default();
        Self::new(&name, &this_platform(), wemailit_core::VERSION)
    }

    /// Cleans the three texts as the server reads them: trimmed, without
    /// control characters, cut to the server's limits, never empty.
    pub fn new(name: &str, platform: &str, version: &str) -> Self {
        fn clean(text: &str, max: usize, fallback: &str) -> String {
            let text = saved::clean_text(text, max);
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

/// The platform as the administrator's Devices table shows it: `Windows 11`,
/// `Windows 10` or `Windows Server`, never a build or an edition.
pub fn platform_name(major: u32, build: u32, server: bool) -> String {
    if server {
        return "Windows Server".to_owned();
    }
    match (major, build) {
        (10, b) if b >= 22_000 => "Windows 11".to_owned(),
        (10, _) => "Windows 10".to_owned(),
        _ => "Windows".to_owned(),
    }
}

#[cfg(windows)]
fn this_platform() -> String {
    let v = windows_version::OsVersion::current();
    platform_name(v.major, v.build, windows_version::is_server())
}

#[cfg(not(windows))]
fn this_platform() -> String {
    match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
    .to_owned()
}

/// Opens the server's page in the person's browser.
pub trait Browser: Send + Sync + std::fmt::Debug + 'static {
    /// Opens `url`; whether it was handed to the browser.
    fn open(&self, url: &Url) -> bool;

    /// Opens `url` and waits for the system's answer: whether it was really
    /// handed to a browser (Open In Your Browser, [`AccountPage`]). Blocks;
    /// called on a blocking thread. Required (no default): an answer that is
    /// not the system's own would make "opened" mean nothing.
    fn open_and_wait(&self, url: &Url) -> bool;

    /// How long Open In Your Browser waits for [`Browser::open_and_wait`]
    /// before it shows the address to open by hand (the system may be
    /// showing a dialog of its own, for example "How do you want to open
    /// this?").
    fn answer_within(&self) -> Duration {
        account_pages::OPEN_WAIT
    }
}

/// The system browser ([`crate::links::open_server_page`]).
#[derive(Debug, Default)]
pub struct SystemBrowser;

impl Browser for SystemBrowser {
    fn open(&self, url: &Url) -> bool {
        crate::links::open_server_page(url, cfg!(debug_assertions))
    }

    fn open_and_wait(&self, url: &Url) -> bool {
        crate::links::open_server_page_and_wait(url, cfg!(debug_assertions)).is_ok()
    }
}

/// Asks the person, outside the window, whether to link this app to a
/// server: before anything is sent to it. The native dialog in the app
/// ([`NativeLinkConfirm`]); tests supply the answer.
pub trait LinkConfirm: Send + Sync + std::fmt::Debug + 'static {
    /// Shows the question naming `server` and waits: `true` only when the
    /// person chose to link. Blocks; called on a blocking thread.
    fn confirm(&self, server: &str) -> bool;
}

/// Tells the window that the lock changed, so it hides the mail at once
/// instead of at its next look at `link_state`.
pub trait LinkEvents: Send + Sync + std::fmt::Debug + 'static {
    /// The mail was locked (`true`) or unlocked.
    fn lock_changed(&self, locked: bool);
}

/// No window to tell (tests, and before the window exists).
#[derive(Debug, Default)]
pub struct NoEvents;

impl LinkEvents for NoEvents {
    fn lock_changed(&self, _locked: bool) {}
}

/// The DOM event the window listens for (see `web/src/link/DesktopLinkGate.tsx`).
pub const LINK_CHANGED_EVENT: &str = "wemailit-link-changed";

/// The app's window: a fixed script that fires [`LINK_CHANGED_EVENT`] (no data
/// goes with it; the page asks `link_state`). No capability is needed for it.
pub struct WindowEvents<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> WindowEvents<R> {
    /// The events of `app`'s main window.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> std::fmt::Debug for WindowEvents<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowEvents")
    }
}

impl<R: tauri::Runtime> LinkEvents for WindowEvents<R> {
    fn lock_changed(&self, _locked: bool) {
        use tauri::Manager as _;
        if let Some(window) = self.app.get_webview_window(crate::MAIN_WINDOW) {
            let script = format!("window.dispatchEvent(new Event({LINK_CHANGED_EVENT:?}))");
            if window.eval(&script).is_err() {
                tracing::debug!(code = "link_event_not_sent", "the window was not told");
            }
        }
    }
}

/// How often `link_start`, Sign In Again and Open The Browser Again may run:
/// `burst` in a row, then one per `every` (as links opened from mail).
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// In a row.
    pub burst: u32,
    /// Then one per this.
    pub every: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            burst: crate::links::OUTSIDE_BURST,
            every: crate::links::OUTSIDE_EVERY,
        }
    }
}

/// What a [`LinkHost`] is made of.
#[derive(Debug)]
pub struct LinkConfig {
    /// The HTTPS client.
    pub http: LinkHttp,
    /// The secret store of the device token and the seal; `None` when the
    /// engine did not start (nothing can be linked then).
    pub tokens: Option<Arc<dyn DeviceTokenStore>>,
    /// `server-link.json`; `None`: kept in memory only.
    pub file: Option<PathBuf>,
    /// The clocks.
    pub clock: Arc<dyn Clock>,
    /// The mail commands, locked and unlocked from here.
    pub mail: MailHost,
    /// The browser.
    pub browser: Arc<dyn Browser>,
    /// The confirmation before linking.
    pub confirm: Arc<dyn LinkConfirm>,
    /// The window, told when the lock changes.
    pub events: Arc<dyn LinkEvents>,
    /// What the app says about itself.
    pub device: DeviceInfo,
    /// One second of every wait here: `pollSeconds`, `Retry-After`, the
    /// check-in interval and [`TICK`] (tests make it shorter).
    pub unit: Duration,
    /// The pace of starting requests and opening the browser.
    pub pace: Pace,
}

impl LinkConfig {
    /// The app's configuration: the platform's TLS, the desktop connect
    /// policy, `http://` to this computer only in debug builds, the system
    /// clock and browser.
    pub fn app(
        mail: MailHost,
        tokens: Option<Arc<dyn DeviceTokenStore>>,
        file: Option<PathBuf>,
        confirm: Arc<dyn LinkConfirm>,
        events: Arc<dyn LinkEvents>,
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
            confirm,
            events,
            device: DeviceInfo::this_computer(),
            unit: Duration::from_secs(1),
            pace: Pace::default(),
        }
    }
}

/// What changes while the app runs.
#[derive(Debug)]
struct Live {
    saved: Saved,
    last_tick_mono: Duration,
    last_tick_wall: i64,
    /// The last check-in did not reach the server.
    unreachable: bool,
    /// The last check-in reached the server, which answered `503
    /// server_busy` (busy for a moment). Never set with `unreachable`.
    busy: bool,
    /// The secret store could not be read at start and nothing believed says
    /// the app is standalone: locked until it can be read.
    token_unknown: bool,
    pending: Option<flow::Pending>,
    /// Changes whenever a link or its token is written or removed: an answer
    /// to a request made before applies to nothing.
    link_gen: u64,
    /// The server the link is known to belong to, from something the app
    /// trusts (the seal entry, a believed file, the device token entry, a
    /// link or check-in this run). Only a link to it is offered Link Again
    /// when its token is gone.
    proven_server: Option<String>,
    /// The offline count when the file was last written.
    saved_offline: u64,
}

/// The writer of `server-link.json` and the seal: one at a time, the newest
/// state last.
#[derive(Debug)]
struct Saving {
    key: Option<Secret>,
    /// The seal state as stored.
    state: SealState,
    /// Write the seal even if nothing changed (a new key).
    force_seal: bool,
    /// The last write failed: write again at the next tick.
    dirty: bool,
}

/// Every waiter's answer, by request generation.
type Finished = Option<(u64, Result<WaitOutcome, CommandError>)>;

#[derive(Debug)]
struct Inner {
    http: LinkHttp,
    tokens: Option<Arc<dyn DeviceTokenStore>>,
    file: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    mail: MailHost,
    browser: Arc<dyn Browser>,
    confirm: Arc<dyn LinkConfirm>,
    events: Arc<dyn LinkEvents>,
    device: DeviceInfo,
    unit: Duration,
    /// Taken before `live`, never after it.
    saving: Mutex<Saving>,
    live: Mutex<Live>,
    /// One check-in at a time.
    checking: tokio::sync::Mutex<()>,
    /// How each request ended; kept for a waiter that comes later.
    results: tokio::sync::watch::Sender<Finished>,
    /// Wakes a polling task (Cancel, a new request).
    wake: tokio::sync::Notify,
    generation: AtomicU64,
    pace: Mutex<OutsideLimiter>,
    /// A link confirmation is open.
    confirming: std::sync::atomic::AtomicBool,
    /// No new confirmation before this monotonic time (after a decline).
    declined_until: Mutex<Option<Duration>>,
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
    /// The server no longer knows the token, or the token is gone.
    Forgotten,
    /// `429`: try again after this many seconds.
    RateLimited(u64),
    /// `503 server_busy`: the server is busy for a moment; try again after
    /// this many seconds. Nothing else changes (not reached, not forgotten).
    Busy(u64),
    /// No usable answer.
    NotReached,
    /// The link changed while it was asked (a new token): the answer applied
    /// to nothing.
    Superseded,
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
    /// The last check-in found the server busy (`503 server_busy`): it is
    /// there, so this is not `unreachable`; the app tries again soon.
    pub busy: bool,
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
    "check_needed",
];

/// Why the app is locked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockView {
    /// `administrator`, `person_blocked`, `sign_in_required`, `offline`,
    /// `unknown_to_server` (Link Again) or `check_needed` (locked until a
    /// check-in reaches the server).
    pub reason: &'static str,
    /// The administrator address the server gave.
    pub administrator_contact: Option<String>,
    /// An administrator's or blocked person's lock whose device token is
    /// gone: it stays; the administrator must help, or the app is set up
    /// again.
    pub link_lost: bool,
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
/// adds nothing; a computer that slept is counted by the wall clock). Only
/// whole monotonic seconds are counted, and the rest is kept for the next
/// tick, so asking often loses nothing. At start, the wall-clock time since
/// the saved checkpoint is added when it is positive (the time the app was
/// closed); a clock set back while it was closed adds nothing. The count never
/// goes down until a check-in reaches the server.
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
fn bounded(value: Option<u64>, default: u64, (min, max): (u64, u64)) -> u64 {
    value.unwrap_or(default).clamp(min, max)
}

/// The token is gone (from the secret store, or the server no longer knows
/// it): an administrator's or a blocked person's lock stays (Link Again is
/// not offered); otherwise the app may be linked again to the same server,
/// but only when that server is `proven` (see `Live::proven_server`): a link
/// nothing trusted vouches for stays locked until checked, which without a
/// token means until the app is set up again.
fn token_gone(link: &mut SavedLink, proven: bool) {
    if link.verdict.held_by_server() {
        link.link_lost = true;
    } else if proven {
        link.verdict = Verdict::Forgotten;
    } else {
        link.check_needed = true;
        return;
    }
    if proven {
        link.check_needed = false;
    }
}

/// Whether `live`'s link is for its proven server.
fn proven(live: &Live) -> bool {
    live.saved
        .link
        .as_ref()
        .is_some_and(|l| live.proven_server.as_deref() == Some(l.server.as_str()))
}

/// The view of `live` at `now`.
fn view(live: &Live, now: i64) -> LinkStateView {
    // A request being finished is not shown: its result is on its way.
    let pending = live
        .pending
        .as_ref()
        .filter(|p| !p.finishing)
        .map(PendingView::from);
    let Some(link) = &live.saved.link else {
        let lock = live.token_unknown.then_some(LockView {
            reason: "check_needed",
            administrator_contact: None,
            link_lost: false,
        });
        return LinkStateView {
            state: if lock.is_some() {
                "locked"
            } else {
                "standalone"
            },
            server: None,
            person: None,
            linked_at: None,
            last_check_in: None,
            unreachable: live.unreachable,
            busy: live.busy,
            offline: None,
            lock,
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
        Verdict::Active if link.check_needed => Some("check_needed"),
        Verdict::Active if link.offline_seconds >= link.offline_limit_seconds => Some("offline"),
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
        busy: live.busy,
        offline,
        lock: reason.map(|reason| LockView {
            reason,
            administrator_contact: if matches!(reason, "offline" | "check_needed") {
                None
            } else {
                link.administrator_contact.clone()
            },
            link_lost: link.link_lost,
        }),
        unlinked: None,
        pending,
    }
}

/// What the files and the secret store say at start (see [`LinkHost::open`]).
struct Opening {
    saved: Saved,
    token_unknown: bool,
    /// A token left over from an unlink the seal entry records: removed now.
    leftover_token: bool,
    /// See `Live::proven_server`.
    proven_server: Option<String>,
}

/// What the app is at start, from the file, the seal entry (`None`: it
/// could not be read) and the device token.
///
/// - The file is believed only when its check passes and its epoch is the
///   seal entry's (an older sealed copy is not).
/// - While the seal entry has a guard, the guard is the anchor: the link is
///   the guard's server, merged with the guard, whatever server or unlink
///   the file names.
/// - An unlink counts (and a token for that server is a leftover) only when
///   the seal entry records it.
fn decide(
    loaded: saved::Loaded,
    seal: Option<&SealState>,
    token: Result<Option<crate::secrets::StoredDeviceToken>, ()>,
    now: i64,
) -> Opening {
    let (mut saved, sealed) = match loaded {
        saved::Loaded::Read { saved, sealed } => (*saved, sealed),
        saved::Loaded::Missing | saved::Loaded::Unreadable => (Saved::default(), false),
    };
    let believed = sealed && seal.is_some_and(|s| s.epoch == saved.epoch);
    if !believed {
        // Not written by this app, an older copy, or its key is gone: a link
        // it names is locked until checked, and its unlink notice counts for
        // nothing.
        if let Some(link) = saved.link.as_mut() {
            link.check_needed = true;
        }
        saved.unlinked = None;
    }
    let mut proven_server = if believed {
        saved.link.as_ref().map(|l| l.server.clone())
    } else {
        None
    };
    let mut unlinked_from = None;
    if let Some(state) = seal {
        saved.epoch = state.epoch;
        if let Some(guard) = &state.link {
            match saved.link.as_mut() {
                Some(link) if link.server == guard.server => guard.merge_into(link),
                _ => {
                    let mut link = SavedLink::recovered(&guard.server, now);
                    guard.merge_into(&mut link);
                    saved.link = Some(link);
                }
            }
            saved.unlinked = None;
            proven_server = Some(guard.server.clone());
        } else if let Some(server) = &state.unlinked {
            // A file still naming that server is from before the unlink.
            if saved.link.as_ref().is_some_and(|l| &l.server == server) && !believed {
                saved.link = None;
            }
            if saved.link.is_none() && saved.unlinked.is_none() {
                saved.unlinked = Some(UnlinkedNotice {
                    server: server.clone(),
                    at: now,
                });
            }
            unlinked_from = Some(server.clone());
        }
    }
    let anchored = seal.is_some_and(|s| s.link.is_some());
    let mut opening = Opening {
        saved,
        token_unknown: false,
        leftover_token: false,
        proven_server,
    };
    let saved = &mut opening.saved;
    match token {
        Ok(Some(stored)) => {
            let same = saved
                .link
                .as_ref()
                .is_some_and(|l| l.server == stored.server);
            if same {
                // The token entry vouches for the server.
                opening.proven_server = Some(stored.server.clone());
            } else if anchored {
                // The guard's link has no token of its own.
                if let Some(link) = saved.link.as_mut() {
                    token_gone(link, true);
                }
            } else if saved.link.is_none() && unlinked_from.as_deref() == Some(&stored.server) {
                opening.leftover_token = true;
            } else {
                tracing::warn!(
                    code = "link_recovered",
                    "a device token without its saved link: locked until the server is reached"
                );
                saved.link = Some(SavedLink::recovered(&stored.server, now));
                saved.unlinked = None;
                opening.proven_server = Some(stored.server.clone());
            }
        }
        Ok(None) => {
            if let Some(link) = saved.link.as_mut() {
                let proven = opening.proven_server.as_deref() == Some(link.server.as_str());
                token_gone(link, proven);
            }
        }
        Err(()) => match saved.link.as_mut() {
            Some(link) => link.check_needed = true,
            None => opening.token_unknown = !believed,
        },
    }
    opening
}

impl LinkHost {
    /// Opens the link: reads the seal, `server-link.json` and the device
    /// token, counts the time the app was closed, and locks or unlocks the
    /// mail (see the module docs for what is believed).
    pub fn open(config: LinkConfig) -> Self {
        let now_wall = config.clock.wall();
        let (key, seal) = read_seal(config.tokens.as_deref());
        let loaded = config
            .file
            .as_deref()
            .map_or(saved::Loaded::Missing, |p| saved::load(p, key.as_ref()));
        let token = config
            .tokens
            .as_ref()
            .map_or(Ok(None), |t| t.device_token().map_err(|_| ()));
        let opening = decide(loaded, seal.as_ref(), token, now_wall);
        if opening.leftover_token {
            let deleted = config
                .tokens
                .as_ref()
                .is_some_and(|t| t.delete_device_token().is_ok());
            if !deleted {
                tracing::warn!(
                    code = "device_token_not_removed",
                    "a device token left over from an unlink could not be removed"
                );
            }
        }
        let saved = opening.saved;
        let pace = Mutex::new(OutsideLimiter::new(config.pace.burst, config.pace.every));
        let host = Self {
            inner: Arc::new(Inner {
                http: config.http,
                tokens: config.tokens,
                file: config.file,
                clock: config.clock.clone(),
                mail: config.mail,
                browser: config.browser,
                confirm: config.confirm,
                events: config.events,
                device: config.device,
                unit: config.unit,
                saving: Mutex::new(Saving {
                    key,
                    state: seal.unwrap_or_default(),
                    force_seal: false,
                    // Written at once: sealed, bounded, recovered.
                    dirty: true,
                }),
                live: Mutex::new(Live {
                    last_tick_mono: config.clock.monotonic(),
                    last_tick_wall: saved.link.as_ref().map_or(now_wall, |l| l.checkpoint_wall),
                    saved,
                    unreachable: false,
                    busy: false,
                    token_unknown: opening.token_unknown,
                    pending: None,
                    link_gen: 0,
                    proven_server: opening.proven_server,
                    saved_offline: 0,
                }),
                checking: tokio::sync::Mutex::new(()),
                results: tokio::sync::watch::Sender::new(None),
                wake: tokio::sync::Notify::new(),
                generation: AtomicU64::new(0),
                pace,
                confirming: std::sync::atomic::AtomicBool::new(false),
                declined_until: Mutex::new(None),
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
        self.commit(|live| {
            let mono_delta = mono.saturating_sub(live.last_tick_mono);
            let wall_delta = wall.saturating_sub(live.last_tick_wall);
            // Whole seconds only; the rest counts at the next tick.
            live.last_tick_mono += Duration::from_secs(mono_delta.as_secs());
            live.last_tick_wall = wall;
            let add = offline::tick_seconds(mono_delta, wall_delta);
            let saved_offline = live.saved_offline;
            if let Some(link) = live.saved.link.as_mut() {
                link.offline_seconds = link.offline_seconds.saturating_add(add);
                link.checkpoint_wall = wall;
                // Saved once a minute of count (a lock change is saved by
                // `commit` itself), not at every look at the state.
                link.offline_seconds >= saved_offline.saturating_add(60)
            } else {
                false
            }
        });
    }

    /// Changes the state with `change` (which says whether it is worth
    /// saving), sets the mail lock to match while still holding the state,
    /// then saves (the newest state last) and tells the window when the lock
    /// changed.
    fn commit(&self, change: impl FnOnce(&mut Live) -> bool) {
        let mut saving = lock(&self.inner.saving);
        let now = self.inner.clock.wall();
        let (snapshot, changed) = {
            let mut live = lock(&self.inner.live);
            let worth = change(&mut live);
            let locked = view(&live, now).state == "locked";
            let changed = self.inner.mail.set_locked(locked).then_some(locked);
            let snapshot = (worth || saving.dirty || changed.is_some()).then(|| {
                live.saved_offline = live.saved.link.as_ref().map_or(0, |l| l.offline_seconds);
                live.saved.clone()
            });
            (snapshot, changed)
        };
        if let Some(snapshot) = snapshot {
            self.write(&mut saving, &snapshot);
        }
        drop(saving);
        if let Some(locked) = changed {
            self.inner.events.lock_changed(locked);
        }
    }

    /// Writes the file and the seal entry (when it changed enough). On a link
    /// or an unlink (a new epoch) the seal entry is written first, so an
    /// unlink is proven by the seal entry itself and a crash in between
    /// leaves a file the seal entry does not believe; otherwise the file
    /// first (the guard, the stricter, is then at most one step behind).
    fn write(&self, saving: &mut Saving, snapshot: &Saved) {
        let state = SealState::of(snapshot);
        let warning = snapshot
            .link
            .as_ref()
            .map_or(0, |l| l.offline_warning_seconds);
        let seal_first = state.epoch != saving.state.epoch;
        if seal_first {
            self.write_seal(saving, state.clone(), warning);
        }
        self.write_file(saving, snapshot);
        if !seal_first {
            self.write_seal(saving, state, warning);
        }
    }

    fn write_file(&self, saving: &mut Saving, snapshot: &Saved) {
        if let Some(path) = &self.inner.file {
            if let Err(err) = saved::store(path, snapshot, saving.key.as_ref()) {
                saving.dirty = true;
                tracing::warn!(
                    code = "link_file_not_saved",
                    kind = ?err.kind(),
                    "the WeMailIt server link could not be saved"
                );
            } else {
                saving.dirty = false;
            }
        } else {
            saving.dirty = false;
        }
    }

    fn write_seal(&self, saving: &mut Saving, state: SealState, warning: u64) {
        let (Some(tokens), Some(key)) = (&self.inner.tokens, &saving.key) else {
            return;
        };
        if !saving.force_seal && !state.worth_writing(&saving.state, warning) {
            return;
        }
        let seal = LinkSeal {
            key: key.clone(),
            guard: serde_json::to_string(&state).ok(),
        };
        if tokens.set_link_seal(&seal).is_ok() {
            saving.state = state;
            saving.force_seal = false;
        } else {
            saving.dirty = true;
            tracing::warn!(
                code = "link_seal_not_saved",
                "the WeMailIt server seal could not be saved"
            );
        }
    }

    /// A seal entry that could not be read (or written) is replaced by a new
    /// one, with a new key and the state just confirmed: called after the
    /// server answered `active`.
    fn repair_seal(&self) {
        if self.inner.tokens.is_none() {
            return;
        }
        {
            let mut saving = lock(&self.inner.saving);
            if saving.key.is_some() {
                return;
            }
            let Some(key) = saved::new_key() else {
                return;
            };
            saving.key = Some(key);
            saving.force_seal = true;
            saving.dirty = true;
        }
        tracing::info!(
            code = "link_seal_renewed",
            "the WeMailIt server seal was renewed"
        );
        self.commit(|_| true);
    }

    /// The state for the UI (without counting time first; see [`Self::tick`]).
    pub fn state(&self) -> LinkStateView {
        view(&lock(&self.inner.live), self.inner.clock.wall())
    }

    /// The check-in interval in use (the server's, or the default).
    pub fn check_in_interval(&self) -> Duration {
        let live = lock(&self.inner.live);
        let seconds = live
            .saved
            .link
            .as_ref()
            .map_or(DEFAULT_CHECK_IN_SECONDS, |l| {
                l.check_in_seconds
                    .clamp(CHECK_IN_BOUNDS.0, CHECK_IN_BOUNDS.1)
            });
        self.inner.unit * u32::try_from(seconds).unwrap_or(3600)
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
        body: &[u8],
    ) -> Result<LinkAnswer, wemailit_core::link_http::LinkHttpError> {
        self.inner
            .http
            .post_json(server, &format!("{API_PREFIX}{path}"), bearer, body)
            .await
    }

    fn device_body(&self, accounts: Option<usize>) -> Vec<u8> {
        let device = &self.inner.device;
        let mut body = json!({
            "deviceName": device.name,
            "platform": device.platform,
            "appVersion": device.version,
        });
        if let Some(count) = accounts {
            body["mailAccounts"] = json!(count.min(1000));
        }
        serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec())
    }

    /// Checks in now (see the module docs) and acts on the answer.
    #[allow(clippy::too_many_lines)] // One arm per answer of the contract.
    pub async fn check_in(&self) -> CheckIn {
        let _one = self.inner.checking.lock().await;
        self.tick();
        let (server, generation, unknown) = {
            let live = lock(&self.inner.live);
            (
                live.saved.link.as_ref().map(|l| l.server.clone()),
                live.link_gen,
                live.token_unknown,
            )
        };
        if server.is_none() && !unknown {
            return CheckIn::NotLinked;
        }
        let Ok(stored) = self.read_token().await else {
            self.commit(|live| {
                live.unreachable = true;
                live.busy = false;
                false
            });
            return CheckIn::NotReached;
        };
        let token = match (server, stored) {
            // The secret store could be read again at last.
            (None, None) => {
                self.commit(|live| {
                    live.token_unknown = false;
                    true
                });
                return CheckIn::NotLinked;
            }
            (None, Some(stored)) => {
                let now = self.inner.clock.wall();
                let server = stored.server.clone();
                self.commit(|live| {
                    live.token_unknown = false;
                    if live.saved.link.is_none() {
                        live.saved.link = Some(SavedLink::recovered(&server, now));
                        live.proven_server = Some(server.clone());
                    }
                    true
                });
                stored
            }
            (Some(server), Some(stored)) if stored.server == server => stored,
            // The token is gone, or belongs to another server: it cannot be
            // asked.
            (Some(_), _) => {
                self.commit(|live| {
                    if live.link_gen == generation {
                        live.unreachable = false;
                        live.busy = false;
                        let proven = proven(live);
                        if let Some(link) = live.saved.link.as_mut() {
                            token_gone(link, proven);
                        }
                    }
                    true
                });
                return CheckIn::Forgotten;
            }
        };
        let Ok(server_url) = Url::parse(&token.server) else {
            return CheckIn::NotReached;
        };
        let accounts = self.inner.mail.account_count().await;
        let body = self.device_body(accounts);
        let answer = self
            .post(&server_url, "/device/check-in", Some(&token.token), &body)
            .await;
        drop(token);
        let current = || lock(&self.inner.live).link_gen == generation;
        match answer {
            Ok(a) if a.status == 200 => {
                let Ok(answer) = serde_json::from_slice::<CheckInAnswer>(&a.body) else {
                    self.commit(|live| {
                        live.unreachable = true;
                        live.busy = false;
                        false
                    });
                    return CheckIn::NotReached;
                };
                let active = answer.status == "active";
                if self.apply_check_in(generation, answer).await {
                    if active {
                        self.repair_seal();
                    }
                    CheckIn::Reached
                } else {
                    CheckIn::Superseded
                }
            }
            Ok(a) if a.status == 401 && is_unauthenticated(&a.body) => {
                if !current() {
                    return CheckIn::Superseded;
                }
                tracing::warn!(
                    code = "link_forgotten",
                    "the WeMailIt server no longer knows this app: locked"
                );
                self.commit(|live| {
                    if live.link_gen == generation {
                        live.unreachable = false;
                        live.busy = false;
                        // The token entry named this server, and its server
                        // answered: it is proven.
                        if let Some(link) = live.saved.link.as_mut() {
                            live.proven_server = Some(link.server.clone());
                            token_gone(link, true);
                        }
                    }
                    true
                });
                CheckIn::Forgotten
            }
            Ok(a) if a.status == 429 => {
                self.commit(|live| {
                    live.unreachable = true;
                    live.busy = false;
                    false
                });
                CheckIn::RateLimited(a.retry_after.unwrap_or(60).clamp(1, 3600))
            }
            // The server answered `503 server_busy`: it is there, but busy
            // for a moment. Not "cannot reach", not a sign-in failure: the
            // link, its token and the verdict stay as they are; only the
            // offline time keeps counting, as nothing was confirmed.
            Ok(a) if a.status == 503 && is_server_busy(&a.body) => {
                self.commit(|live| {
                    live.unreachable = false;
                    live.busy = true;
                    false
                });
                CheckIn::Busy(
                    a.retry_after
                        .unwrap_or(crate::commands::error::SERVER_BUSY_RETRY_SECONDS)
                        .clamp(1, 3600),
                )
            }
            Ok(_) | Err(_) => {
                self.commit(|live| {
                    live.unreachable = true;
                    live.busy = false;
                    false
                });
                CheckIn::NotReached
            }
        }
    }

    /// Applies a `200` check-in made for link generation `generation`;
    /// `false` when the link changed meanwhile (nothing applied).
    #[allow(clippy::too_many_lines)] // One verdict, applied in one commit.
    async fn apply_check_in(&self, generation: u64, answer: CheckInAnswer) -> bool {
        let now = self.inner.clock.wall();
        if answer.status == "unlinked" {
            // Back to standalone: the mail and the accounts stay; the server
            // and the token are forgotten. A new epoch: the seal entry (which
            // records the unlink) is written first, then the file with the
            // notice, and the token removed last: a crash in between leaves a
            // token the next start removes because the seal entry says so,
            // never a link without its token.
            let mut applied = false;
            self.commit(|live| {
                if live.link_gen != generation {
                    return false;
                }
                let Some(link) = live.saved.link.take() else {
                    return false;
                };
                applied = true;
                live.saved.unlinked = Some(UnlinkedNotice {
                    server: link.server,
                    at: now,
                });
                live.saved.epoch += 1;
                live.proven_server = None;
                live.link_gen += 1;
                live.unreachable = false;
                live.busy = false;
                flow::end_pending(&self.inner.results, live, WaitOutcome::Cancelled);
                true
            });
            if !applied {
                return false;
            }
            self.inner.wake.notify_waiters();
            if let Some(tokens) = self.inner.tokens.clone() {
                let deleted = tokio::task::spawn_blocking(move || tokens.delete_device_token())
                    .await
                    .is_ok_and(|r| r.is_ok());
                if !deleted {
                    // Removed at the next start (the saved unlink says so).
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
            return true;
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
            OFFLINE_LIMIT_BOUNDS,
        );
        let mut applied = false;
        self.commit(|live| {
            if live.link_gen != generation {
                return false;
            }
            let Some(link) = live.saved.link.as_mut() else {
                return false;
            };
            applied = true;
            live.unreachable = false;
            live.busy = false;
            live.proven_server = Some(link.server.clone());
            link.verdict = verdict;
            link.check_needed = false;
            link.link_lost = false;
            link.offline_seconds = 0;
            link.checkpoint_wall = now;
            link.last_check_in = Some(answer.server_time.unwrap_or(now));
            if let Some(id) = answer
                .device_id
                .map(|id| saved::clean_text(&id, saved::MAX_DEVICE_ID))
                .filter(|id| !id.is_empty())
            {
                link.device_id = id;
            }
            if let Some(person) = answer.person {
                link.person = Some(person.bounded());
            }
            link.administrator_contact = if verdict == Verdict::Active {
                None
            } else {
                answer
                    .administrator_contact
                    .map(|c| saved::clean_text(&c, saved::MAX_ADDRESS))
                    .filter(|c| !c.is_empty())
            };
            link.check_in_seconds = bounded(
                answer.check_in_seconds,
                DEFAULT_CHECK_IN_SECONDS,
                CHECK_IN_BOUNDS,
            );
            link.offline_limit_seconds = limit;
            link.offline_warning_seconds = bounded(
                answer.offline_warning_seconds,
                DEFAULT_OFFLINE_WARNING_SECONDS,
                (0, limit),
            );
            true
        });
        applied
    }

    /// Checks in at start and every `checkInSeconds`, counting offline time
    /// every [`TICK`]. Runs until the app exits.
    pub async fn run(self) {
        loop {
            let wait = match self.check_in().await {
                CheckIn::RateLimited(seconds) | CheckIn::Busy(seconds) => {
                    self.inner.unit * u32::try_from(seconds).unwrap_or(3600)
                }
                _ => self.check_in_interval(),
            };
            let tick = self.inner.unit * u32::try_from(TICK.as_secs()).unwrap_or(60);
            let mut left = wait;
            while !left.is_zero() {
                let step = left.min(tick);
                tokio::time::sleep(step).await;
                left = left.saturating_sub(step);
                self.tick();
            }
        }
    }
}

/// The seal's key and state; a new key when there is none yet. A seal that
/// cannot be read is left as it is (nothing is believed sealed) until a
/// check-in the server answers `active` renews it
/// (`LinkHost::repair_seal`).
fn read_seal(tokens: Option<&dyn DeviceTokenStore>) -> (Option<Secret>, Option<SealState>) {
    let Some(tokens) = tokens else {
        return (None, None);
    };
    match tokens.link_seal() {
        Ok(Some(seal)) => match seal.guard.as_deref() {
            None => (Some(seal.key), Some(SealState::default())),
            Some(text) => {
                if let Ok(state) = serde_json::from_str::<SealState>(text) {
                    (Some(seal.key), Some(state))
                } else {
                    tracing::warn!(
                        code = "link_seal_unreadable",
                        "the WeMailIt server seal could not be read"
                    );
                    (None, None)
                }
            }
        },
        Ok(None) => {
            let Some(key) = saved::new_key() else {
                return (None, None);
            };
            let seal = LinkSeal {
                key: key.clone(),
                guard: None,
            };
            if tokens.set_link_seal(&seal).is_ok() {
                (Some(key), Some(SealState::default()))
            } else {
                tracing::warn!(
                    code = "link_seal_not_saved",
                    "the WeMailIt server seal could not be saved"
                );
                (None, None)
            }
        }
        Err(_) => {
            tracing::warn!(
                code = "link_seal_unreadable",
                "the WeMailIt server seal could not be read"
            );
            (None, None)
        }
    }
}

/// A `401` in the server's own error shape (`code: "unauthenticated"`); a
/// proxy's `401` is not believed.
fn is_unauthenticated(body: &[u8]) -> bool {
    error_code(body).as_deref() == Some("unauthenticated")
}

/// `503 server_busy`: the WeMailIt server itself said it is busy for a
/// moment (`AppError::calm` on the server). A `503` without that code (a
/// proxy's page while the server is down) is not believed to be the server.
fn is_server_busy(body: &[u8]) -> bool {
    error_code(body).as_deref() == Some("server_busy")
}

/// The `code` of an error body, when it is one.
fn error_code(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Problem {
        code: String,
    }
    serde_json::from_slice::<Problem>(body).ok().map(|p| p.code)
}

// ---------------------------------------------------------------------------
// The server's answers (read leniently: unknown fields are ignored)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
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
