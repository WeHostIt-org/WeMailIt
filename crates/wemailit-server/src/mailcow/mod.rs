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

/// Mailcow control's in-memory state, one per server.
pub struct Runtime {
    transport: Transport,
    guard: Mutex<Guard>,
    link_attempts: Mutex<HashMap<String, (i64, u32)>>,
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
            link_attempts: Mutex::new(HashMap::new()),
        }
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        self.guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Seconds until requests to Mailcow may go out again, while they are held
    /// back after refused keys.
    pub fn paused(&self, now: i64) -> Option<i64> {
        self.guard().check(now).err()
    }

    /// Counts one Reset Password page request of `client`; `Err(seconds)` when
    /// it has made too many.
    ///
    /// # Errors
    ///
    /// The seconds to wait.
    pub fn link_attempt(&self, client: &str, now: i64) -> Result<(), i64> {
        let mut map = self
            .link_attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, (start, _)| *start > now - LINK_WINDOW_SECONDS);
        if map.len() > 10_000 {
            map.clear();
        }
        let entry = map.entry(client.to_owned()).or_insert((now, 0));
        if entry.1 >= LINK_ATTEMPTS {
            return Err((entry.0 + LINK_WINDOW_SECONDS - now).max(1));
        }
        entry.1 += 1;
        Ok(())
    }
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
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("address", &self.address)
            .field("reach", &self.reach)
            .field("key", &"[redacted]")
            .field("saved", &self.saved)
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
/// host as `address`.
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
        Some(MailServer::Mailcow { host }) if mail_server_host(&host) == address.host() => {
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
                },
            }))
        })
        .await?;
    let loaded = loaded.ok_or(MailcowError::NotSetUp)?;
    if !allow_refused {
        if let Some((_, why)) = loaded.control.key_refused {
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
async fn send(
    state: &AppState,
    target: &Target,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    max_bytes: usize,
    is_write: bool,
) -> Result<Answer, MailcowError> {
    let now = state.clock().now();
    if let Err(retry_after) = state.mailcow().guard().check(now) {
        return Err(MailcowError::Paused { retry_after });
    }
    let answer = match state
        .mailcow()
        .transport
        .send(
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
            let sent = matches!(
                e,
                TransportError::Lost(_) | TransportError::Timeout | TransportError::TooLarge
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
        state.mailcow().guard().refused(now);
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
        403 => {
            let now = state.clock().now();
            state
                .db()
                .call(move |c| store::mark_read_only(c, now))
                .await?;
            Err(MailcowError::ReadOnlyKey)
        }
        s if s >= 500 => Err(MailcowError::OutcomeUnknown),
        s => {
            tracing::warn!(status = s, "Mailcow answered a change unexpectedly");
            Err(MailcowError::Unreachable(Unreachable::NotMailcow))
        }
    }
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
    let version = read(state, target, &Read::Version).await?;
    let version = version
        .get("version")
        .and_then(Value::as_str)
        .map(|v| {
            v.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
                .take(40)
                .collect::<String>()
        })
        .filter(|v| !v.is_empty());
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
        403 => KeyAccess::ReadOnly,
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
