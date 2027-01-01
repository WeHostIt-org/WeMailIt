//! Mailcow control (Administration · Mailcow): WeMailIt reads and changes a
//! Mailcow server through Mailcow's API, with a key an administrator saved.
//!
//! - [`http`]: the vetted HTTPS transport (address rules, connect policy, no
//!   redirects, time and size limits, certificate verification always on);
//! - [`client`]: the fixed routes (`get`, `add`, `edit` only: **there is no
//!   delete route**) and how answers are read (a write is decided by the
//!   answer's content, never by HTTP 200);
//! - [`guard`]: refused keys are counted and requests held back well before
//!   Mailcow's ban (10 refusals in 10 minutes); a refused saved key is never
//!   used again by itself;
//! - [`store`]: the saved connection, confirmations and Reset Password links;
//! - [`people`]: what the People pages call (Block Sign-In of a person's
//!   mailbox, whether Mailcow control is available), with a fake for tests.
//!
//! The API key is sealed in `encrypted_secrets` ([`store::API_KEY_SLOT`]); it
//! is never returned by a route, logged, audited or put in a URL or an error.
//! It lives in memory only in [`Zeroizing`] buffers for the length of a call.

pub mod client;
pub mod guard;
pub mod http;
pub mod people;
pub mod store;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hyper::Method;
use serde_json::Value;
use wemailit_sql::Conn;
use zeroize::Zeroizing;

use self::client::{KeyRefusal, Read, Refusal, Write, WriteOutcome};
use self::guard::Guard;
use self::http::{Address, Answer, Reach, Transport, TransportError};
use self::store::{Control, KeyAccess, API_KEY_SLOT};
use crate::settings::MailServer;
use crate::AppState;

/// Reset Password links last this long.
pub const LINK_SECONDS: i64 = 24 * 3600;

/// Reset Password page requests (check or set) allowed per client address in
/// [`LINK_WINDOW_SECONDS`].
pub const LINK_ATTEMPTS: u32 = 20;
/// The window of [`LINK_ATTEMPTS`].
pub const LINK_WINDOW_SECONDS: i64 = 15 * 60;

/// Entries the link throttle keeps at most; the oldest go first.
const LINK_CLIENTS: usize = 10_000;

/// Refused keys remembered for requests that were waiting when the refusal
/// came back.
const RECENT_REFUSALS: usize = 16;

/// Which keys Mailcow accepted or refused, for [`send`]: a key that has not
/// been accepted since start-up or since its last refusal goes out one request
/// at a time, and requests made ready before it was refused are not sent.
#[derive(Default)]
struct Keys {
    /// Counts refusals; the saved connection remembers it when it is read
    /// ([`load`]), any other request when it starts.
    epoch: u64,
    /// The refusals of keys not accepted again since, newest last.
    refused: Vec<RefusedKey>,
    /// The fingerprint of the last key Mailcow accepted.
    trusted: Option<[u8; 32]>,
}

/// One refusal in [`Keys`].
struct RefusedKey {
    /// [`Keys::epoch`] after it.
    epoch: u64,
    /// The key's fingerprint.
    print: [u8; 32],
    why: KeyRefusal,
    /// Whether it was used as the saved key.
    saved: bool,
}

impl Keys {
    /// Records a refusal.
    fn refuse(&mut self, print: [u8; 32], why: KeyRefusal, saved: bool) {
        self.epoch += 1;
        self.refused.push(RefusedKey {
            epoch: self.epoch,
            print,
            why,
            saved,
        });
        if self.refused.len() > RECENT_REFUSALS {
            self.refused.remove(0);
        }
        if self.trusted == Some(print) {
            self.trusted = None;
        }
    }

    /// Records that Mailcow accepted the key in a request made ready at
    /// `epoch`. An answer that crossed a later refusal changes nothing.
    fn accept(&mut self, print: [u8; 32], epoch: u64) {
        if self.refused_since(print, epoch).is_none() {
            self.refused.retain(|r| r.print != print);
            self.trusted = Some(print);
        }
    }

    /// Why the key was refused after `epoch`, if it was.
    fn refused_since(&self, print: [u8; 32], epoch: u64) -> Option<KeyRefusal> {
        self.refused
            .iter()
            .find(|r| r.epoch > epoch && r.print == print)
            .map(|r| r.why)
    }

    /// Why the key was refused as the saved key, if it was and was not
    /// accepted since: known here before the database has the mark.
    fn refused_as_saved(&self, print: [u8; 32]) -> Option<KeyRefusal> {
        self.refused
            .iter()
            .rev()
            .find(|r| r.saved && r.print == print)
            .map(|r| r.why)
    }
}

/// Mailcow control's in-memory state, one per server.
pub struct Runtime {
    transport: Transport,
    guard: Mutex<Guard>,
    keys: Mutex<Keys>,
    /// One request at a time for a key not yet accepted.
    serial: tokio::sync::Mutex<()>,
    link_attempts: Mutex<HashMap<String, (i64, u32)>>,
    mailbox_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("mailcow::Runtime").finish_non_exhaustive()
    }
}

impl Runtime {
    /// A runtime whose transport trusts the platform store, or (test builds
    /// only) the given TLS configuration.
    pub fn new(tls_override: Option<Arc<rustls::ClientConfig>>) -> Self {
        Self {
            transport: Transport::new(tls_override),
            guard: Mutex::new(Guard::default()),
            keys: Mutex::new(Keys::default()),
            serial: tokio::sync::Mutex::new(()),
            link_attempts: Mutex::new(HashMap::new()),
            mailbox_locks: Mutex::new(HashMap::new()),
        }
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        self.guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn keys(&self) -> std::sync::MutexGuard<'_, Keys> {
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Holds one mailbox's reset link and sign-in changes in order on this
    /// server: Block Sign-In, Turn Off, Withdraw Link and setting a password
    /// through a link never overlap for the same mailbox. Keyed without case
    /// (Mailcow compares usernames without case).
    pub async fn lock_mailbox(&self, mailbox: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.mailbox_lock(mailbox).lock_owned().await
    }

    /// [`Self::lock_mailbox`], waiting at most until `deadline`: `None` when
    /// another change of the mailbox still holds it then.
    pub async fn lock_mailbox_until(
        &self,
        mailbox: &str,
        deadline: tokio::time::Instant,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        tokio::time::timeout_at(deadline, self.mailbox_lock(mailbox).lock_owned())
            .await
            .ok()
    }

    fn mailbox_lock(&self, mailbox: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .mailbox_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, l| Arc::strong_count(l) > 1);
        map.entry(mailbox.to_ascii_lowercase()).or_default().clone()
    }

    /// Seconds until requests to Mailcow may go out again, while they are held
    /// back after refused keys.
    pub fn paused(&self, now: i64) -> Option<i64> {
        self.guard().check(now).err()
    }

    /// Counts one Reset Password page request of `client` (an IPv6 address by
    /// its /64, which one sender usually holds whole); `Err(seconds)` when it
    /// has made too many. When too many clients are counted, the oldest are
    /// forgotten first; nobody's count is reset wholesale.
    ///
    /// # Errors
    ///
    /// The seconds to wait.
    pub fn link_attempt(&self, client: std::net::IpAddr, now: i64) -> Result<(), i64> {
        let key = throttle_key(client);
        let mut map = self
            .link_attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, (start, _)| *start > now - LINK_WINDOW_SECONDS);
        while map.len() >= LINK_CLIENTS && !map.contains_key(&key) {
            let oldest = map
                .iter()
                .min_by_key(|(_, (start, _))| *start)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => map.remove(&k),
                None => break,
            };
        }
        let entry = map.entry(key).or_insert((now, 0));
        if entry.1 >= LINK_ATTEMPTS {
            return Err((entry.0 + LINK_WINDOW_SECONDS - now).max(1));
        }
        entry.1 += 1;
        Ok(())
    }
}

/// The link throttle's key: an IPv4 address whole (also written as IPv6), an
/// IPv6 address by its /64.
fn throttle_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(a) => a.to_string(),
        std::net::IpAddr::V6(a) => a.to_ipv4_mapped().map_or_else(
            || {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            },
            |v4| v4.to_string(),
        ),
    }
}

/// Which key went where, for telling keys apart in memory only (never stored
/// or logged).
fn fingerprint(target: &Target) -> [u8; 32] {
    let both = Zeroizing::new(format!(
        "{}\n{}",
        target.address.origin(),
        target.key.as_str()
    ));
    crate::crypto::hash_token(&both)
}

/// Why a Mailcow call did not give an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreachable {
    /// Not reachable (name, connection, TLS handshake).
    Network,
    /// The certificate could not be verified.
    Certificate,
    /// No answer in time.
    Timeout,
    /// A redirect (never followed).
    Redirect,
    /// An answer larger than allowed.
    TooLarge,
    /// Too many requests to Mailcow at once.
    Busy,
    /// The connect policy refused the address (a private or special address
    /// without the private network statement, cloud metadata, a port).
    AddressNotAllowed,
    /// An answer that is not Mailcow's API.
    NotMailcow,
}

impl Unreachable {
    /// Plain words for the administrator.
    pub fn message(self) -> &'static str {
        match self {
            Self::Network => "Mailcow could not be reached.",
            Self::Certificate => "Mailcow's certificate could not be verified.",
            Self::Timeout => "Mailcow did not answer in time.",
            Self::Redirect => "Mailcow answered with a redirect. Check the address.",
            Self::TooLarge => "Mailcow's answer was larger than WeMailIt reads.",
            Self::Busy => "WeMailIt is busy talking to Mailcow. Try again in a moment.",
            Self::AddressNotAllowed => {
                "WeMailIt does not contact that address. A Mailcow on a private network is \
                 allowed only when the Mail Server is this Mailcow and is marked as on a \
                 private network."
            }
            Self::NotMailcow => "The answer did not come from Mailcow's API. Check the address.",
        }
    }

    /// For the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Certificate => "certificate",
            Self::Timeout => "timeout",
            Self::Redirect => "redirect",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
            Self::AddressNotAllowed => "address_not_allowed",
            Self::NotMailcow => "not_mailcow",
        }
    }
}

/// Why Mailcow control could not do what was asked.
#[derive(Debug)]
pub enum MailcowError {
    /// No connection saved.
    NotSetUp,
    /// Allow Changes From WeMailIt is off.
    ChangesOff,
    /// The key is read-only.
    ReadOnlyKey,
    /// Mailcow refused the key (now or earlier: the saved key is marked).
    KeyRefused(KeyRefusal),
    /// Requests are held back after refused keys.
    Paused {
        /// Seconds to wait.
        retry_after: i64,
    },
    /// No usable answer; for a change, nothing was sent.
    Unreachable(Unreachable),
    /// A change was sent and the answer was lost: it may have been made.
    OutcomeUnknown,
    /// Mailcow refused the change.
    Refused(Refusal),
    /// Mailcow does not have that item.
    NotFound,
    /// The server database failed.
    Database(anyhow::Error),
}

impl From<anyhow::Error> for MailcowError {
    fn from(e: anyhow::Error) -> Self {
        Self::Database(e)
    }
}

impl MailcowError {
    /// For the audit log's `result` and `reason`.
    pub fn audit(&self) -> (&'static str, String) {
        match self {
            Self::NotSetUp => ("refused", "not_set_up".into()),
            Self::ChangesOff => ("refused", "changes_off".into()),
            Self::ReadOnlyKey => ("refused", "read_only_key".into()),
            Self::KeyRefused(r) => ("refused", format!("key_{}", r.as_str())),
            Self::Paused { .. } => ("refused", "paused".into()),
            Self::Unreachable(u) => ("unreachable", u.as_str().into()),
            Self::OutcomeUnknown => ("unknown", "connection_lost".into()),
            Self::Refused(r) => ("refused", r.key.clone()),
            Self::NotFound => ("refused", "not_found".into()),
            Self::Database(_) => ("failed", "database".into()),
        }
    }
}

/// A connection ready to call: the address, whether a private address may be
/// contacted, and the key (zeroized when dropped; redacted in `Debug`).
pub struct Target {
    address: Address,
    reach: Reach,
    key: Zeroizing<String>,
    /// The saved key (a 401 marks it refused).
    saved: bool,
    /// [`Keys::epoch`] when the saved connection was read: a refusal of the
    /// key after that holds this request back. `None`: counted from when the
    /// request starts.
    epoch: Option<u64>,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("address", &self.address)
            .field("reach", &self.reach)
            .field("key", &"[redacted]")
            .field("saved", &self.saved)
            .field("epoch", &self.epoch)
            .finish()
    }
}

impl Target {
    /// A connection with a key that is not saved (a Test before Save).
    pub fn unsaved(address: Address, reach: Reach, key: Zeroizing<String>) -> Self {
        Self {
            address,
            reach,
            key,
            saved: false,
            epoch: None,
        }
    }

    /// The address.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// The same, as the saved key: a refusal marks the saved key refused.
    #[must_use]
    pub fn as_saved(mut self) -> Self {
        self.saved = true;
        self
    }

    /// The key, for sealing it. Keep the borrow short.
    pub fn key_bytes(&self) -> &[u8] {
        self.key.as_bytes()
    }
}

/// The saved connection and its target.
#[derive(Debug)]
pub struct Loaded {
    /// The saved settings.
    pub control: Control,
    /// Where and with which key.
    pub target: Target,
}

/// Whether a private address may be contacted for `address`: only when the
/// Mail Server is a Mailcow with the same host that the administrator stated is
/// on a private network.
///
/// # Errors
///
/// Database errors.
pub fn reach_for(conn: &Conn, address: &Address) -> anyhow::Result<Reach> {
    let same_host = match crate::store::mail_server(conn)? {
        Some(MailServer::Mailcow { host }) => mail_server_host(&host) == address.host(),
        _ => false,
    };
    Ok(Reach {
        private_network: same_host && crate::store::mail_server_private_network(conn)?,
    })
}

/// The host of the Mail Server's Mailcow host setting (which may carry a port).
pub fn mail_server_host(host: &str) -> String {
    Address::parse(host).map_or_else(|_| host.to_ascii_lowercase(), |a| a.host().to_owned())
}

/// Opens a sealed key.
fn open_key(
    state: &AppState,
    conn: &Conn,
    slot: &str,
) -> anyhow::Result<Option<Zeroizing<String>>> {
    let Some(sealed) = crate::store::get_secret(conn, slot)? else {
        return Ok(None);
    };
    let bytes = state.keys().open(slot, &sealed)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("the sealed Mailcow key is not text"))?;
    Ok(Some(Zeroizing::new(text.to_owned())))
}

/// The First Time Setup key, when the Mail Server is a Mailcow with the same
/// address as `address`: scheme (always `https`), host and port, so the key is
/// never sent to another service on the same host.
///
/// # Errors
///
/// Database or decryption errors.
pub fn setup_key_for(
    state: &AppState,
    conn: &Conn,
    address: &Address,
) -> anyhow::Result<Option<Zeroizing<String>>> {
    match crate::store::mail_server(conn)? {
        Some(MailServer::Mailcow { host })
            if Address::parse(&host).ok().as_ref() == Some(address) =>
        {
            open_key(state, conn, crate::store::MAILCOW_API_KEY)
        }
        _ => Ok(None),
    }
}

/// Reads the saved connection without contacting Mailcow. With
/// `allow_refused` false, a key marked refused answers
/// [`MailcowError::KeyRefused`] (no automatic retry).
///
/// # Errors
///
/// [`MailcowError::NotSetUp`], [`MailcowError::KeyRefused`], database errors.
pub async fn load(state: &AppState, allow_refused: bool) -> Result<Loaded, MailcowError> {
    let st = state.clone();
    // Taken before the database is read: a refusal from here on is seen by
    // [`send`], whether or not the database has the mark yet.
    let epoch = state.mailcow().keys().epoch;
    let loaded = state
        .db()
        .call(move |c| {
            let Some(control) = store::control(c)? else {
                return Ok(None);
            };
            let Ok(address) = Address::parse(&control.address) else {
                return Ok(None);
            };
            let Some(key) = open_key(&st, c, API_KEY_SLOT)? else {
                return Ok(None);
            };
            let reach = reach_for(c, &address)?;
            Ok(Some(Loaded {
                control,
                target: Target {
                    address,
                    reach,
                    key,
                    saved: true,
                    epoch: Some(epoch),
                },
            }))
        })
        .await?;
    let loaded = loaded.ok_or(MailcowError::NotSetUp)?;
    if !allow_refused {
        if let Some((_, why)) = loaded.control.key_refused {
            return Err(MailcowError::KeyRefused(why));
        }
        // Refused a moment ago, the mark still on its way to the database.
        let print = fingerprint(&loaded.target);
        let refused = state.mailcow().keys().refused_as_saved(print);
        if let Some(why) = refused {
            return Err(MailcowError::KeyRefused(why));
        }
    }
    Ok(loaded)
}

fn unreachable_of(e: &TransportError) -> Unreachable {
    match e {
        TransportError::AddressRefused(_) => Unreachable::AddressNotAllowed,
        TransportError::Network(_) | TransportError::Lost(_) => Unreachable::Network,
        TransportError::Certificate => Unreachable::Certificate,
        TransportError::Timeout => Unreachable::Timeout,
        TransportError::Redirect(_) => Unreachable::Redirect,
        TransportError::TooLarge => Unreachable::TooLarge,
        TransportError::Busy => Unreachable::Busy,
    }
}

/// Sends one request through the guard. A 401 is counted, the saved key is
/// marked refused, and nothing is retried.
///
/// The guard is checked when the request starts and again once it holds a
/// connection slot, and a request whose key was refused while it waited (for
/// the saved key: since [`load`] read it) is not sent. A refusal is recorded
/// before its slot is given back, so the request that takes the slot next always
/// sees it. A key Mailcow has not accepted since start-up or since its last
/// refusal goes out one request at a time, so requests queued behind a refused
/// one never reach Mailcow; an accepted key uses all slots (at most
/// [`http::MAX_CONCURRENT`] refusals can then come back at once, far below
/// Mailcow's ban).
#[allow(clippy::too_many_lines)] // the checks before, the request, the 401 after
async fn send(
    state: &AppState,
    target: &Target,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    max_bytes: usize,
    is_write: bool,
) -> Result<Answer, MailcowError> {
    let rt = state.mailcow();
    let print = fingerprint(target);
    let (epoch, trusted) = {
        let k = rt.keys();
        (target.epoch.unwrap_or(k.epoch), k.trusted == Some(print))
    };
    let now = state.clock().now();
    if let Err(retry_after) = rt.guard().check(now) {
        return Err(MailcowError::Paused { retry_after });
    }
    let _serial = if trusted {
        None
    } else {
        Some(
            tokio::time::timeout(http::PERMIT_WAIT, rt.serial.lock())
                .await
                .map_err(|_| MailcowError::Unreachable(Unreachable::Busy))?,
        )
    };
    let slot = rt
        .transport
        .slot()
        .await
        .map_err(|e| MailcowError::Unreachable(unreachable_of(&e)))?;
    // Again, now that the slot is taken: a refusal that came back while this
    // request waited holds it back.
    let refused_meanwhile = rt.keys().refused_since(print, epoch);
    if let Some(why) = refused_meanwhile {
        return Err(MailcowError::KeyRefused(why));
    }
    if let Err(retry_after) = rt.guard().check(state.clock().now()) {
        return Err(MailcowError::Paused { retry_after });
    }
    let answer = match rt
        .transport
        .send(
            &slot,
            &target.address,
            target.reach,
            &target.key,
            method,
            path,
            body,
            max_bytes,
        )
        .await
    {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(error = %e, address = ?target.address, "Mailcow request failed");
            // A redirect answered a request that was sent: for a change, the
            // honest answer is that it is not known whether Mailcow acted.
            let sent = matches!(
                e,
                TransportError::Lost(_)
                    | TransportError::Timeout
                    | TransportError::TooLarge
                    | TransportError::Redirect(_)
            );
            return Err(if is_write && sent {
                MailcowError::OutcomeUnknown
            } else {
                MailcowError::Unreachable(unreachable_of(&e))
            });
        }
    };
    if answer.status == 401 {
        let why = KeyRefusal::of(&answer.body);
        let now = state.clock().now();
        rt.guard().refused(now);
        rt.keys().refuse(print, why, target.saved);
        // Only now: a request waiting for the slot must find the refusal.
        drop(slot);
        tracing::warn!(
            reason = why.as_str(),
            saved = target.saved,
            "Mailcow refused the API key; not retried"
        );
        if target.saved {
            state
                .db()
                .call(move |c| store::mark_key_refused(c, why, now))
                .await?;
        }
        return Err(MailcowError::KeyRefused(why));
    }
    // Mailcow accepted the key (any answer but 401 means it did).
    rt.keys().accept(print, epoch);
    drop(slot);
    Ok(answer)
}

/// One read. Reads never change anything in Mailcow.
///
/// # Errors
///
/// See [`MailcowError`].
pub async fn read(state: &AppState, target: &Target, route: &Read) -> Result<Value, MailcowError> {
    debug_assert!(
        !matches!(route, Read::QuarantineItem(_) | Read::Dkim(_)),
        "answers that may carry mail or a private key are read with read_bytes"
    );
    let body = read_bytes(state, target, route).await?;
    serde_json::from_slice(&body).map_err(|_| MailcowError::Unreachable(Unreachable::NotMailcow))
}

/// One read, as the raw answer (zeroized when dropped), for answers that may
/// carry what WeMailIt must not keep (a quarantined message, a private key):
/// the caller parses only the fields it keeps.
///
/// # Errors
///
/// See [`MailcowError`].
pub async fn read_bytes(
    state: &AppState,
    target: &Target,
    route: &Read,
) -> Result<Zeroizing<Vec<u8>>, MailcowError> {
    let answer = send(
        state,
        target,
        Method::GET,
        &route.path(),
        None,
        route.max_bytes(),
        false,
    )
    .await?;
    match answer.status {
        200 => Ok(answer.body),
        404 => Err(MailcowError::NotFound),
        s => {
            tracing::warn!(status = s, "Mailcow answered a read unexpectedly");
            Err(MailcowError::Unreachable(Unreachable::NotMailcow))
        }
    }
}

/// One change. Checked again here, whatever the caller did: the saved key, the
/// key read-write and the switch on. Decided from the answer's content.
///
/// # Errors
///
/// See [`MailcowError`]; [`MailcowError::Refused`] when Mailcow refused it.
pub async fn write(
    state: &AppState,
    loaded: &Loaded,
    route: Write,
    body: &Value,
) -> Result<(), MailcowError> {
    if !loaded.target.saved {
        return Err(MailcowError::NotSetUp);
    }
    if loaded.control.key_access != KeyAccess::ReadWrite {
        return Err(MailcowError::ReadOnlyKey);
    }
    if !loaded.control.changes_allowed {
        return Err(MailcowError::ChangesOff);
    }
    let bytes = serde_json::to_vec(body).map_err(|e| MailcowError::Database(e.into()))?;
    let answer = send(
        state,
        &loaded.target,
        Method::POST,
        route.path(),
        Some(bytes),
        client::MAX_SMALL_BYTES,
        true,
    )
    .await?;
    match answer.status {
        200 => match client::parse_write(&answer.body) {
            Ok(WriteOutcome::Done) => Ok(()),
            Ok(WriteOutcome::Refused(r)) => Err(MailcowError::Refused(r)),
            Err(_) => Err(MailcowError::OutcomeUnknown),
        },
        403 if client::is_read_only_refusal(&answer.body) => {
            let now = state.clock().now();
            state
                .db()
                .call(move |c| store::mark_read_only(c, now))
                .await?;
            Err(MailcowError::ReadOnlyKey)
        }
        s if s >= 500 => Err(MailcowError::OutcomeUnknown),
        s => {
            // 400, 403 for another reason, 404, 405...: Mailcow turned the
            // request away before acting on it.
            tracing::warn!(status = s, "Mailcow did not accept a change");
            Err(MailcowError::Refused(client::not_accepted(s)))
        }
    }
}

/// Mailcow's version from `get/status/version`, kept to letters, digits, `-`,
/// `.` and `_` (at most 40), as stored and shown.
pub fn version_of(answer: &Value) -> Option<String> {
    answer
        .get("version")
        .and_then(Value::as_str)
        .map(|v| {
            v.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
                .take(40)
                .collect::<String>()
        })
        .filter(|v| !v.is_empty())
}

/// What a Test found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tested {
    /// What the key may do.
    pub access: KeyAccess,
    /// Mailcow's version.
    pub version: Option<String>,
    /// Domains Mailcow reported.
    pub domains: usize,
}

/// Tests a key: reads the version and the domains, then asks what the key may
/// do with the key check (an `edit` of a category Mailcow does not have, with no
/// items: a read-only key is refused with 403, a read-write key gets 404;
/// nothing is changed). Three requests; a refused key stops at the first.
///
/// # Errors
///
/// See [`MailcowError`].
pub async fn test(state: &AppState, target: &Target) -> Result<Tested, MailcowError> {
    let version = version_of(&read(state, target, &Read::Version).await?);
    let domains = read(state, target, &Read::Domains).await?;
    let domains = client::elements(&domains).len();
    let probe =
        serde_json::to_vec(&client::key_check()).map_err(|e| MailcowError::Database(e.into()))?;
    let answer = send(
        state,
        target,
        Method::POST,
        Write::KeyCheck.path(),
        Some(probe),
        client::MAX_SMALL_BYTES,
        false,
    )
    .await?;
    let access = match answer.status {
        403 if client::is_read_only_refusal(&answer.body) => KeyAccess::ReadOnly,
        404 => KeyAccess::ReadWrite,
        s => {
            tracing::warn!(status = s, "Mailcow answered the key check unexpectedly");
            return Err(MailcowError::Unreachable(Unreachable::NotMailcow));
        }
    };
    Ok(Tested {
        access,
        version,
        domains,
    })
}

/// Who made a change, for the audit log.
#[derive(Debug, Clone)]
pub struct Actor {
    /// The administrator's user id.
    pub user_id: i64,
    /// Their email address.
    pub email: String,
    /// The client address of the request.
    pub client_ip: String,
}

/// Records a Mailcow change (or a refused one) in the audit log: action
/// `mailcow.<what>`, details `{target, result, reason?, ...extra}`. Never a key,
/// a password or a link.
///
/// # Errors
///
/// Database errors.
pub fn audit(
    conn: &Conn,
    actor: &Actor,
    action: &str,
    target: &str,
    outcome: Result<(), &MailcowError>,
    extra: Option<Value>,
    now: i64,
) -> anyhow::Result<()> {
    let mut details = serde_json::json!({ "target": target });
    match outcome {
        Ok(()) => details["result"] = "done".into(),
        Err(e) => {
            let (result, reason) = e.audit();
            details["result"] = result.into();
            details["reason"] = reason.into();
        }
    }
    if let Some(Value::Object(extra)) = extra {
        for (k, v) in extra {
            details[k] = v;
        }
    }
    crate::store::audit(
        conn,
        &crate::store::NewAudit {
            actor_user_id: Some(actor.user_id),
            actor: &actor.email,
            action,
            client_ip: Some(&actor.client_ip),
            details,
        },
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> std::net::IpAddr {
        s.parse().unwrap()
    }

    fn v4(n: u32) -> std::net::IpAddr {
        std::net::IpAddr::V4(std::net::Ipv4Addr::from(n))
    }

    #[test]
    fn a_refused_key_holds_back_what_was_ready_before_until_accepted_again() {
        let (key, other) = ([1; 32], [2; 32]);
        let why = KeyRefusal::WrongKey;
        let mut k = Keys::default();
        k.accept(key, k.epoch);
        assert_eq!(k.trusted, Some(key));
        let before = k.epoch;
        k.refuse(key, why, true);
        assert_eq!(k.trusted, None);
        assert_eq!(k.refused_since(key, before), Some(why));
        assert_eq!(k.refused_since(other, before), None);
        assert_eq!(k.refused_as_saved(key), Some(why));
        // An answer to a request from before the refusal does not undo it.
        k.accept(key, before);
        assert_eq!(k.trusted, None);
        assert_eq!(k.refused_as_saved(key), Some(why));
        // A Test made after it that Mailcow accepts does.
        k.accept(key, k.epoch);
        assert_eq!(k.trusted, Some(key));
        assert_eq!(k.refused_as_saved(key), None);
        // A key refused in a Test before Save is not the saved key.
        k.refuse(other, why, false);
        assert_eq!(k.refused_as_saved(other), None);
        assert_eq!(k.trusted, Some(key), "the saved key is still accepted");
    }

    #[test]
    fn the_link_throttle_counts_ipv6_by_64() {
        let rt = Runtime::new(None);
        // Twenty from one /64, each address different: the 21st is refused.
        for i in 0..LINK_ATTEMPTS {
            assert!(rt
                .link_attempt(ip(&format!("2001:db8:1:2::{:x}", i + 1)), 1000)
                .is_ok());
        }
        assert!(rt.link_attempt(ip("2001:db8:1:2:ffff::1"), 1000).is_err());
        // Another /64 has its own budget; IPv4 written as IPv6 is IPv4.
        assert!(rt.link_attempt(ip("2001:db8:1:3::1"), 1000).is_ok());
        assert_eq!(throttle_key(ip("::ffff:192.0.2.7")), "192.0.2.7");
        assert_eq!(throttle_key(ip("2001:db8:1:2::5")), "2001:db8:1:2::/64");
    }

    #[test]
    fn the_link_throttle_forgets_the_oldest_first_never_everyone() {
        // A full table forgets its oldest clients one by one: a busy client
        // that came later stays counted. All within one window.
        let rt = Runtime::new(None);
        let busy = ip("198.51.100.1");
        let others = u32::try_from(LINK_CLIENTS - 1).unwrap();
        for i in 0..others {
            rt.link_attempt(v4(0x0A00_0000 + i), 1000).unwrap();
        }
        for _ in 0..LINK_ATTEMPTS {
            rt.link_attempt(busy, 1100).unwrap();
        }
        for i in 0..100 {
            rt.link_attempt(v4(0x0B00_0000 + i), 1200).unwrap();
        }
        assert!(rt.link_attempt(busy, 1300).is_err(), "still counted");
        assert!(rt.link_attempts.lock().unwrap().len() <= LINK_CLIENTS);
        // The newest of the others are still counted too.
        assert!(rt
            .link_attempts
            .lock()
            .unwrap()
            .contains_key(&throttle_key(v4(0x0B00_0000 + 99))));
    }
}
