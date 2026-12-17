//! Link and Sign In Again: a request to the server, the code on screen, the
//! browser, and a polling task of the request's own (see the parent module).
//!
//! - One task polls each request, whether or not anybody waits: `link_wait`
//!   only listens for its end. A second waiter joins the first and gets the
//!   same answer, and an answer that came while nobody waited is kept for
//!   the next one (`Inner::results`).
//! - The wait ends by the app's monotonic clock: the server's
//!   `expiresInSeconds` (never more than [`MAX_REQUEST_LIFE`]) plus a little
//!   for the way back. `expiresAt` is for display only: this computer's
//!   clock may differ from the server's.
//! - A `linked` answer is taken only while its request is still the current
//!   one and the app is still in the state the flow started from; it is
//!   claimed first, so Cancel or a new request cannot interleave.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::Url;
use wemailit_core::link_http::{parse_server_address, LinkAnswer, LinkHttpError};
use wemailit_core::Secret;
use zeroize::Zeroizing;

use super::saved::{
    self, LockReason, Owner, SavedLink, Verdict, CHECK_IN_BOUNDS, DEFAULT_CHECK_IN_SECONDS,
    DEFAULT_OFFLINE_LIMIT_SECONDS, DEFAULT_OFFLINE_WARNING_SECONDS, OFFLINE_LIMIT_BOUNDS,
};
use super::{bounded, lock, origin, Finished, LinkConfirm, LinkHost, Live};
use crate::commands::error::{CommandError, ErrorCode};

/// How long a link request is waited for after the server's
/// `expiresInSeconds`, for the time its answers take to arrive.
const EXPIRY_GRACE: Duration = Duration::from_secs(30);

/// The longest a request is waited for, whatever the server says (10
/// minutes in the contract).
pub const MAX_REQUEST_LIFE: u64 = 15 * 60;

/// After the person declines a server, no new confirmation for this long.
pub const DECLINE_PAUSE: Duration = Duration::from_secs(5);

/// The longest host name shown in the confirmation (a DNS name's limit), so
/// the name is always readable there.
const MAX_HOST: usize = 253;

/// Which flow a request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowKind {
    /// Link (or link again after the server forgot the app).
    Link,
    /// Sign In Again.
    SignIn,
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
    /// Cancelled in the app, replaced by a new request, or no longer
    /// possible (the server unlinked the app meanwhile).
    Cancelled,
}

/// A request waiting for the browser.
#[derive(Debug, Clone)]
pub(super) struct Pending {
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
    /// The link generation when it started.
    link_gen: u64,
    /// A `linked` answer is being taken: Cancel and new requests wait.
    pub(super) finishing: bool,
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
    /// When the request stops working (the server's clock; for display).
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

/// Ends the pending request of `live` (if any) with `outcome`, for its
/// waiters.
pub(super) fn end_pending(
    results: &tokio::sync::watch::Sender<Finished>,
    live: &mut Live,
    outcome: WaitOutcome,
) {
    if let Some(p) = live.pending.take() {
        results.send_replace(Some((p.generation, Ok(outcome))));
    }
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

/// `503` (`server_busy`, or a proxy's own 503): the server answered, but is
/// busy for a moment. Its own `503 server_busy`, never "could not reach".
fn busy_error(retry_after: Option<u64>) -> CommandError {
    CommandError::server_busy(retry_after)
}

fn forgotten_error() -> CommandError {
    CommandError::conflict("This server no longer knows this app. Link it again.")
}

/// `409`: the person did not confirm the server. Nothing was sent.
pub fn link_declined() -> CommandError {
    CommandError::conflict("WeMailIt did not link this app. Nothing was sent to the server.")
}

/// Marks a confirmation open until dropped (also when the command is
/// abandoned while the dialog is shown).
struct Confirming<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Confirming<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The label of the button that links, in [`NativeLinkConfirm`].
pub const LINK_BUTTON: &str = "Link This App";

/// The native confirmation (`rfd`) over the app's main window, a warning with
/// the buttons Cancel and Link This App. Cancel is the default (Enter), and
/// Escape or closing the dialog also answer no (see
/// `crate::commands::accounts::NativeServerConfirm`, which works the same
/// way).
pub struct NativeLinkConfirm<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> NativeLinkConfirm<R> {
    /// The dialog for `app`'s main window.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> std::fmt::Debug for NativeLinkConfirm<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeLinkConfirm")
    }
}

/// The question of the dialog, naming `server`.
pub fn confirm_text(server: &str) -> String {
    format!(
        "Link this app to {server}?\n\nThe administrator of {server} will see this computer's \
         name, its Windows version and the app version, and will be able to lock this app. \
         Only that server can unlink it again.\n\nGo on only if {server} is your organisation's \
         WeMailIt server and you typed its address yourself."
    )
}

impl<R: tauri::Runtime> LinkConfirm for NativeLinkConfirm<R> {
    fn confirm(&self, server: &str) -> bool {
        use tauri::Manager as _;
        let mut dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Link To A WeMailIt Server")
            .set_description(confirm_text(server))
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                crate::commands::accounts::CANCEL_BUTTON.to_owned(),
                LINK_BUTTON.to_owned(),
            ));
        if let Some(window) = self.app.get_webview_window(crate::MAIN_WINDOW) {
            dialog = dialog.set_parent(&window);
        }
        matches!(dialog.show(), rfd::MessageDialogResult::Custom(label) if label == LINK_BUTTON)
    }
}

impl LinkHost {
    /// Reads a typed server address as it will be used.
    ///
    /// # Errors
    ///
    /// `422 validation_failed` on `serverAddress`.
    pub fn check_address(&self, typed: &str) -> Result<Url, CommandError> {
        let url = parse_server_address(typed, self.inner.http.plain_loopback_allowed())
            .map_err(|p| CommandError::problem("serverAddress", "invalid", p.message()))?;
        if url.host_str().map_or(0, str::len) > MAX_HOST {
            return Err(CommandError::problem(
                "serverAddress",
                "invalid",
                "This server name is too long.",
            ));
        }
        Ok(url)
    }

    /// `link_check_now`: paced like the other link commands, then a check-in.
    ///
    /// # Errors
    ///
    /// `429` when asked faster than a person clicks.
    pub async fn check_now(&self) -> Result<super::CheckIn, CommandError> {
        self.paced()?;
        Ok(self.check_in().await)
    }

    /// `429` when requests come faster than a person clicks.
    pub(super) fn paced(&self) -> Result<(), CommandError> {
        if lock(&self.inner.pace).allow(Instant::now()) {
            Ok(())
        } else {
            Err(CommandError::rate_limited(1))
        }
    }

    /// Link (or link again to the same server after it forgot this app):
    /// asks the person to confirm the server (a native dialog), then asks the
    /// server for a request, opens its page in the browser and returns what
    /// to show.
    ///
    /// # Errors
    ///
    /// `409 conflict` while linked ("only your administrator can unlink") or
    /// when the person declines, `422` for the address, `429` (too fast, or
    /// from the server), `502 server_unreachable`, `503 server_busy` (the
    /// server is busy for a moment), `500` when the engine is not running.
    pub async fn start_link(&self, typed: &str) -> Result<PendingView, CommandError> {
        let server = self.check_address(typed)?;
        if self.inner.tokens.is_none() {
            return Err(not_running());
        }
        let link_gen = {
            let live = lock(&self.inner.live);
            if live.token_unknown {
                return Err(CommandError::conflict(
                    "This app is locked until it reaches its WeMailIt server.",
                ));
            }
            if let Some(link) = &live.saved.link {
                if link.verdict != Verdict::Forgotten || link.link_lost {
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
            live.link_gen
        };
        self.paced()?;
        let now = self.inner.clock.monotonic();
        if let Some(until) = *lock(&self.inner.declined_until) {
            if let Some(rest) = until.checked_sub(now).filter(|d| !d.is_zero()) {
                let left = rest.as_secs().max(1);
                return Err(CommandError::rate_limited(left));
            }
        }
        // One confirmation at a time.
        if self
            .inner
            .confirming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(CommandError::conflict(
                "WeMailIt is already asking you to confirm a server. Answer that window first.",
            ));
        }
        let open = Confirming(&self.inner.confirming);
        let confirm = self.inner.confirm.clone();
        let shown = origin(&server);
        let yes = tokio::task::spawn_blocking(move || confirm.confirm(&shown))
            .await
            .unwrap_or(false);
        drop(open);
        if !yes {
            *lock(&self.inner.declined_until) = Some(self.inner.clock.monotonic() + DECLINE_PAUSE);
            return Err(link_declined());
        }
        let body = self.device_body(None);
        let answer = self.post(&server, "/device-links", None, &body).await;
        self.begin(FlowKind::Link, server, link_gen, answer)
    }

    /// Sign In Again, for a `sign_in_required` lock.
    ///
    /// # Errors
    ///
    /// `409 conflict` when the app does not need it (or the server says so),
    /// `429`, `502`, `500`.
    pub async fn start_sign_in_again(&self) -> Result<PendingView, CommandError> {
        let (server, link_gen) = {
            let live = lock(&self.inner.live);
            match &live.saved.link {
                Some(SavedLink {
                    server,
                    verdict:
                        Verdict::Locked {
                            reason: LockReason::SignInRequired,
                        },
                    link_lost: false,
                    ..
                }) => (server.clone(), live.link_gen),
                _ => {
                    return Err(CommandError::conflict(
                        "This app does not need to sign in again.",
                    ))
                }
            }
        };
        self.paced()?;
        let server_url = Url::parse(&server).map_err(|_| CommandError::internal())?;
        let token = match self.read_token().await {
            Ok(Some(stored)) if stored.server == server => stored.token,
            Ok(_) => {
                let _ = self.check_in().await;
                return Err(forgotten_error());
            }
            Err(()) => return Err(CommandError::internal()),
        };
        let answer = self
            .post(&server_url, "/device/sign-in-requests", Some(&token), b"{}")
            .await;
        drop(token);
        if matches!(&answer, Ok(a) if a.status == 401 || a.status == 409) {
            // The server's view wins: ask it what to show.
            let _ = self.check_in().await;
            return Err(match answer {
                Ok(a) if a.status == 401 => forgotten_error(),
                _ => CommandError::conflict("This app does not need to sign in again."),
            });
        }
        self.begin(FlowKind::SignIn, server_url, link_gen, answer)
    }

    /// Reads the server's answer to a new request, keeps the request, opens
    /// the browser and starts polling.
    fn begin(
        &self,
        kind: FlowKind,
        server: Url,
        link_gen: u64,
        answer: Result<LinkAnswer, LinkHttpError>,
    ) -> Result<PendingView, CommandError> {
        let shown = origin(&server);
        let answer = answer.map_err(|_| unreachable_error(&shown))?;
        match answer.status {
            201 => {}
            429 => return Err(CommandError::rate_limited(answer.retry_after.unwrap_or(60))),
            503 => return Err(busy_error(answer.retry_after)),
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
        // Counted by this app's steady clock from now: the server's clock and
        // this computer's may differ.
        let lasts = created
            .expires_in_seconds
            .map_or(MAX_REQUEST_LIFE, |s| s.min(MAX_REQUEST_LIFE));
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut poll_token = created.poll_token;
        let pending = Pending {
            kind,
            server,
            request_id: created.request_id,
            poll_token: Secret::new(std::mem::take(&mut *poll_token)),
            code: created.code,
            expires_at: created.expires_at,
            poll_seconds: created.poll_seconds.unwrap_or(3).clamp(1, 30),
            browser,
            give_up: self.inner.clock.monotonic() + Duration::from_secs(lasts) + EXPIRY_GRACE,
            generation,
            link_gen,
            finishing: false,
        };
        let view = PendingView::from(&pending);
        let url = pending.browser.clone();
        {
            let mut live = lock(&self.inner.live);
            if live.pending.as_ref().is_some_and(|p| p.finishing) {
                return Err(CommandError::conflict(
                    "WeMailIt is finishing the link that was just approved.",
                ));
            }
            // A request that was waiting is replaced: its waiters hear so.
            end_pending(&self.inner.results, &mut live, WaitOutcome::Cancelled);
            live.pending = Some(pending);
        }
        self.inner.wake.notify_waiters();
        if !self.inner.browser.open(&url) {
            tracing::warn!(
                code = "link_browser_not_opened",
                "the browser could not be opened"
            );
        }
        tokio::spawn(self.clone().poll(generation));
        Ok(view)
    }

    /// Opens the request's page in the browser again.
    ///
    /// # Errors
    ///
    /// `409 conflict` without a request; `429` when asked too fast.
    pub fn open_browser_again(&self) -> Result<(), CommandError> {
        let url = lock(&self.inner.live)
            .pending
            .as_ref()
            .map(|p| p.browser.clone())
            .ok_or_else(|| CommandError::conflict("Nothing is waiting for the browser."))?;
        self.paced()?;
        self.inner.browser.open(&url);
        Ok(())
    }

    /// Cancels the request in the app (the server's request then expires). A
    /// request whose approval is being taken is not cancelled: it ends as
    /// linked.
    pub fn cancel(&self) {
        {
            let mut live = lock(&self.inner.live);
            if live.pending.as_ref().is_some_and(|p| p.finishing) {
                return;
            }
            end_pending(&self.inner.results, &mut live, WaitOutcome::Cancelled);
        }
        self.inner.wake.notify_waiters();
    }

    /// Waits until the current request is linked, denied, expired or
    /// cancelled. Several waiters get the same answer; an answer that came
    /// while nobody waited is given to the next one.
    ///
    /// # Errors
    ///
    /// `409 conflict` without a request (or a kept answer); the request's
    /// own error, such as `500` when the token could not be stored.
    pub async fn wait(&self) -> Result<WaitOutcome, CommandError> {
        let mut results = self.inner.results.subscribe();
        let pending = lock(&self.inner.live)
            .pending
            .as_ref()
            .map(|p| p.generation);
        let Some(target) = pending else {
            // A request's result is kept under `live` as it ends, so a
            // request seen ended has its result kept already.
            let latest = self.inner.generation.load(Ordering::SeqCst);
            let kept: Finished = results.borrow().clone();
            return match kept {
                Some((generation, result)) if generation == latest => result,
                _ => Err(CommandError::conflict(
                    "Nothing is waiting for the browser.",
                )),
            };
        };
        loop {
            let seen: Finished = results.borrow_and_update().clone();
            if let Some((generation, result)) = seen {
                if generation == target {
                    return result;
                }
            }
            if results.changed().await.is_err() {
                return Ok(WaitOutcome::Cancelled);
            }
        }
    }

    /// Ends request `generation` with `result` if it is still the current one.
    fn end(&self, generation: u64, result: Result<WaitOutcome, CommandError>) {
        let mut live = lock(&self.inner.live);
        if live
            .pending
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            live.pending = None;
            self.inner.results.send_replace(Some((generation, result)));
        }
    }

    /// Polls request `generation` every `pollSeconds` until it ends.
    async fn poll(self, generation: u64) {
        let outcome = loop {
            let Some(pending) = lock(&self.inner.live)
                .pending
                .clone()
                .filter(|p| p.generation == generation && !p.finishing)
            else {
                // Cancelled or replaced: whoever did it told the waiters.
                return;
            };
            if self.inner.clock.monotonic() > pending.give_up {
                self.end(generation, Ok(WaitOutcome::Expired));
                break WaitOutcome::Expired;
            }
            let body = poll_body(&pending.poll_token);
            let answer = self
                .post(
                    &pending.server,
                    &format!("/device-links/{}/poll", pending.request_id),
                    None,
                    &body,
                )
                .await;
            drop(body);
            let mut pause = pending.poll_seconds;
            match answer {
                Ok(a) if a.status == 200 => {
                    // An answer that cannot be read: poll again.
                    if let Ok(poll) = serde_json::from_slice::<PollAnswer>(&a.body) {
                        match poll.status.as_str() {
                            "waiting" => {}
                            "denied" => {
                                self.end(generation, Ok(WaitOutcome::Denied));
                                break WaitOutcome::Denied;
                            }
                            "linked" => {
                                // The request stays pending (finishing) until
                                // its result is out, so a waiter that comes
                                // meanwhile waits for it.
                                let result = self.finish(&pending, poll).await;
                                self.end(generation, result);
                                return;
                            }
                            _ => {
                                self.end(generation, Ok(WaitOutcome::Expired));
                                break WaitOutcome::Expired;
                            }
                        }
                    }
                }
                // A wrong or forgotten request reads as unknown.
                Ok(a) if a.status == 404 => {
                    self.end(generation, Ok(WaitOutcome::Expired));
                    break WaitOutcome::Expired;
                }
                // Busy (`429`, or `503 server_busy`): wait as long as it asks.
                Ok(a) if a.status == 429 || a.status == 503 => {
                    pause = a.retry_after.unwrap_or(pause).clamp(1, 120);
                }
                // Not reached: try again until the request expires.
                Ok(_) | Err(_) => {}
            }
            let pause = self.inner.unit * u32::try_from(pause).unwrap_or(30);
            let _ = tokio::time::timeout(pause, self.inner.wake.notified()).await;
        };
        // A Sign In Again whose answer was lost may have replaced the token
        // on the server already: ask it what the app is now.
        if outcome == WaitOutcome::Expired {
            let sign_in = lock(&self.inner.live).saved.link.as_ref().is_some_and(|l| {
                l.verdict
                    == Verdict::Locked {
                        reason: LockReason::SignInRequired,
                    }
            });
            if sign_in {
                let _ = self.check_in().await;
            }
        }
    }

    /// Whether the flow of `pending` may still be completed: the request is
    /// the current one, and the app is in the state it started from.
    fn may_finish(live: &Live, pending: &Pending) -> bool {
        let server = origin(&pending.server);
        if live.link_gen != pending.link_gen || live.token_unknown {
            return false;
        }
        match (pending.kind, &live.saved.link) {
            (FlowKind::Link, None) => true,
            (FlowKind::Link, Some(link)) => {
                link.verdict == Verdict::Forgotten && !link.link_lost && link.server == server
            }
            (FlowKind::SignIn, Some(link)) => {
                link.server == server
                    && !link.link_lost
                    && link.verdict
                        == Verdict::Locked {
                            reason: LockReason::SignInRequired,
                        }
            }
            (FlowKind::SignIn, None) => false,
        }
    }

    /// Linked: keep the token in the secret store, the link in the file, then
    /// check in.
    #[allow(clippy::too_many_lines)] // Claim, store, write: one sequence.
    async fn finish(
        &self,
        pending: &Pending,
        poll: PollAnswer,
    ) -> Result<WaitOutcome, CommandError> {
        // Claim the request: from here Cancel and a new request wait.
        {
            let mut live = lock(&self.inner.live);
            let current = live
                .pending
                .as_ref()
                .is_some_and(|p| p.generation == pending.generation && !p.finishing);
            // A late answer for a replaced request leaves the newer one alone.
            if !current {
                return Ok(WaitOutcome::Cancelled);
            }
            if !Self::may_finish(&live, pending) {
                end_pending(&self.inner.results, &mut live, WaitOutcome::Cancelled);
                return Ok(WaitOutcome::Cancelled);
            }
            if let Some(p) = live.pending.as_mut() {
                p.finishing = true;
            }
        }
        let shown = origin(&pending.server);
        let Some(mut token) = poll
            .device_token
            .filter(|t| (1..=512).contains(&t.len()) && !t.chars().any(char::is_control))
        else {
            return Err(unexpected_error(&shown));
        };
        let Some(tokens) = self.inner.tokens.clone() else {
            return Err(not_running());
        };
        let token = Secret::new(std::mem::take(&mut *token));
        if pending.kind == FlowKind::Link {
            // An earlier unlink by this server no longer applies: say so in
            // the seal entry (a new epoch, written first) before the new
            // token is stored, so a crash before the link is saved never
            // makes the next start remove the new token as a leftover.
            self.commit(|live| {
                if live.saved.unlinked.take().is_some() {
                    live.saved.epoch += 1;
                    true
                } else {
                    false
                }
            });
        }
        let for_store = shown.clone();
        let store = tokens.clone();
        let stored = tokio::task::spawn_blocking(move || store.set_device_token(&for_store, token))
            .await
            .map_err(|_| CommandError::internal())
            .and_then(|r| r.map_err(|_| CommandError::internal()));
        if stored.is_err() {
            tracing::error!(
                code = "device_token_not_stored",
                "the device token could not be stored; the app stays as it was"
            );
            return Err(CommandError::new(
                500,
                ErrorCode::Internal,
                match pending.kind {
                    FlowKind::Link => {
                        "WeMailIt could not keep the link in Windows Credential Manager. Nothing \
                         was changed on this computer; ask your administrator to remove the new \
                         device."
                    }
                    FlowKind::SignIn => {
                        "WeMailIt could not keep the new sign-in in Windows Credential Manager. \
                         The server has already replaced the old one, so this app will ask to be \
                         linked again. Ask your administrator to remove the old device."
                    }
                },
            ));
        }
        let now = self.inner.clock.wall();
        let limit = bounded(
            poll.offline_limit_seconds,
            DEFAULT_OFFLINE_LIMIT_SECONDS,
            OFFLINE_LIMIT_BOUNDS,
        );
        let check_in = bounded(
            poll.check_in_seconds,
            DEFAULT_CHECK_IN_SECONDS,
            CHECK_IN_BOUNDS,
        );
        let kind = pending.kind;
        let device_id = poll.device_id.map_or_else(String::new, |id| {
            saved::clean_text(&id, saved::MAX_DEVICE_ID)
        });
        let person = poll.person.map(Owner::bounded);
        let mut written = false;
        self.commit(|live| {
            // Still the state the flow started from (an unlink may have come
            // in meanwhile).
            if !Self::may_finish(live, pending) {
                return false;
            }
            written = true;
            live.unreachable = false;
            live.busy = false;
            let keep = live.saved.link.take().filter(|_| kind == FlowKind::SignIn);
            let (linked_at, old_person, contact) = keep.map_or((now, None, None), |l| {
                (l.linked_at, l.person, l.administrator_contact)
            });
            live.saved.link = Some(SavedLink {
                server: shown.clone(),
                device_id,
                person: person.or(old_person),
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
                check_needed: false,
                link_lost: false,
            });
            live.saved.unlinked = None;
            // A new epoch: every older sealed file is refused from now on.
            live.saved.epoch += 1;
            live.proven_server = Some(shown.clone());
            live.link_gen += 1;
            true
        });
        if !written {
            // The token stored above belongs to nothing on this computer now.
            let _ = tokio::task::spawn_blocking(move || tokens.delete_device_token()).await;
            return Ok(WaitOutcome::Cancelled);
        }
        tracing::info!(code = "link_linked", "linked to a WeMailIt server");
        let _ = self.check_in().await;
        Ok(WaitOutcome::Linked)
    }
}

/// The poll request's body, wiped when dropped.
fn poll_body(poll_token: &Secret) -> Zeroizing<Vec<u8>> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        poll_token: &'a str,
    }
    Zeroizing::new(
        serde_json::to_vec(&Body {
            poll_token: poll_token.expose(),
        })
        .unwrap_or_default(),
    )
}

// ---------------------------------------------------------------------------
// The server's answers (read leniently: unknown fields are ignored). No
// `Debug`: they hold tokens, which are wiped when dropped.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedAnswer {
    request_id: String,
    poll_token: Zeroizing<String>,
    code: String,
    expires_at: i64,
    expires_in_seconds: Option<u64>,
    link_path: String,
    poll_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollAnswer {
    status: String,
    device_token: Option<Zeroizing<String>>,
    device_id: Option<String>,
    person: Option<Owner>,
    check_in_seconds: Option<u64>,
    offline_limit_seconds: Option<u64>,
}
