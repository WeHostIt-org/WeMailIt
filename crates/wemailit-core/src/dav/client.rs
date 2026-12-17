//! The DAV HTTP client: HTTP/1.1 over TLS to the account's own mail host,
//! with HTTP Basic sign-in, bounded in every direction.
//!
//! - One connection at a time per [`DavSession`], kept open between requests
//!   (HTTP keep-alive) and opened again when the server closes it. Each
//!   connection goes through the dialer's DAV rule
//!   ([`crate::net::ConnectPolicy`] `check_dav`) and a TLS handshake that
//!   verifies the certificate for the mail host.
//! - The session holds one of the owner's connection permits for its life.
//! - Requests carry only `Host`, `Authorization`, `User-Agent: WeMailIt`,
//!   `Accept`, `Accept-Encoding: identity`, and as needed `Depth`,
//!   `Content-Type`, `If-Match` / `If-None-Match`. Cookies are never sent or
//!   kept. An answer with a `Content-Encoding` other than `identity`
//!   (compressed) is refused before its body is read.
//! - Answers: the head at most [`super::MAX_HEAD_BYTES`] and
//!   [`super::MAX_HEADERS`] fields; the body counted while it streams in
//!   against the request's cap and the operation's byte budget (a
//!   `Content-Length` over the cap stops it at once but is never trusted);
//!   the head within `head`, no pause in the body longer than `idle`, each
//!   request within `request`, everything within the operation's deadline.
//! - Redirects: see [`DavSession::send`].
//!
//! Nothing about a request's path or the server's answer is logged: only
//! the method, the status and fixed descriptions.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{DavTimes, MAX_HEADERS, MAX_HEAD_BYTES, MAX_REDIRECTS};
use crate::config::AccountConfig;
use crate::error::{Error, Result};
use crate::net::{ConnectionPermit, Dialer};
use crate::secret::Secret;
use crate::tls::TlsConfigCache;

/// What WeMailIt calls itself.
const USER_AGENT: &str = "WeMailIt";

/// The largest body of a redirect read (and dropped) to keep the connection.
const REDIRECT_BODY: usize = 64 * 1024;

/// The text of the [`Error::TooMany`] for one answer over its request's cap
/// (the sync asks a too-large multiget again in halves).
pub(crate) const ANSWER_TOO_LARGE: &str =
    "The calendar and contacts service sent a larger answer than WeMailIt reads";

/// Opens DAV sessions to accounts' mail hosts. One per engine; cheap to
/// clone.
#[derive(Debug, Clone)]
pub(crate) struct DavConnector {
    dialer: Dialer,
    tls: Arc<TlsConfigCache>,
    /// [`super::DAV_PORT`]; a test's listener only with `test-support` or in
    /// tests.
    port: u16,
    times: DavTimes,
}

impl DavConnector {
    /// A connector over the engine's dialer (its connect policy), verifying
    /// certificates against the platform trust store, on [`super::DAV_PORT`].
    pub(crate) fn new(dialer: Dialer) -> Self {
        Self {
            dialer,
            tls: Arc::new(TlsConfigCache::default()),
            port: super::DAV_PORT,
            times: DavTimes::default(),
        }
    }

    /// Trusts `source` instead of the platform store (tests and the
    /// `test-support` feature only).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn with_tls(mut self, source: crate::tls::TlsSource) -> Self {
        self.tls = Arc::new(TlsConfigCache::new(source));
        self
    }

    /// Asks the mail host on `port` instead of 443 (tests and the
    /// `test-support` feature only: a local listener). The dialer's DAV rule
    /// is told the same port ([`Dialer::with_dav_test_port`]); the host is
    /// still the account's own and every other check applies.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self.dialer = self.dialer.with_dav_test_port(port);
        self
    }

    /// Asks on `port` without telling the dialer's DAV rule (tests of that
    /// rule: it must refuse).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_port_unchecked(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Other time limits (tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_times(mut self, times: DavTimes) -> Self {
        self.times = times;
        self
    }

    pub(crate) fn times(&self) -> DavTimes {
        self.times
    }

    /// Checks the connect policy's DAV rule for `config` before anything is
    /// resolved (the port, the host, the IMAP endpoint).
    pub(crate) fn check_account(&self, config: &AccountConfig) -> Result<()> {
        let host = config.imap.host.trim();
        self.dialer
            .check_dav(host, self.port, host, config.imap.port)
    }

    /// Opens a session to `config`'s mail host, signing in as `user` with
    /// `password`, holding `permit`, for an operation that must end by
    /// `deadline`. Connects at once, so an unreachable service is known
    /// before anything is asked.
    ///
    /// # Errors
    ///
    /// [`Error::Connect`] (server `DAV`) for the policy, TCP, TLS or no
    /// answer; [`Error::AuthenticationFailed`] (empty, see
    /// [`super::sign_in_refused`]) for a user name Basic cannot carry (a
    /// `:`) or a control character in it or in the password.
    pub(crate) async fn open(
        &self,
        config: &AccountConfig,
        user: &str,
        password: &Secret,
        permit: Option<ConnectionPermit>,
        deadline: Instant,
    ) -> Result<DavSession> {
        let auth = basic_auth(user, password)?;
        self.open_with(config, Some(auth), permit, deadline).await
    }

    /// TLS failures are told apart ([`Error::TlsSetup`]): Detect Settings.
    #[must_use]
    pub(crate) fn with_typed_tls_failures(mut self) -> Self {
        self.tls = Arc::new(self.tls.typed_copy());
        self
    }

    /// Opens a session to `config`'s mail host that **sends no credentials**
    /// (no `Authorization` header), for Detect Settings ([`crate::detect`]):
    /// exactly [`ANONYMOUS_REQUESTS`] request, **no redirect followed** (a
    /// redirect comes back with [`DavResponse::redirect_refused`]), at most
    /// [`ANONYMOUS_BYTES`] bytes.
    ///
    /// # Errors
    ///
    /// As [`DavConnector::open`].
    pub(crate) async fn open_anonymous(
        &self,
        config: &AccountConfig,
        deadline: Instant,
    ) -> Result<DavSession> {
        let mut session = self.open_with(config, None, None, deadline).await?;
        session.bytes_left = ANONYMOUS_BYTES;
        session.requests_left = ANONYMOUS_REQUESTS;
        session.follow_redirects = false;
        Ok(session)
    }

    async fn open_with(
        &self,
        config: &AccountConfig,
        auth: Option<HeaderValue>,
        permit: Option<ConnectionPermit>,
        deadline: Instant,
    ) -> Result<DavSession> {
        let endpoint = Endpoint::for_account(config, self.port)?;
        let mut session = DavSession {
            connector: self.clone(),
            endpoint,
            mail_host: config.imap.host.trim().to_owned(),
            mail_port: config.imap.port,
            auth,
            conn: None,
            deadline,
            bytes_left: super::MAX_OPERATION_BYTES,
            requests_left: super::MAX_OPERATION_REQUESTS,
            follow_redirects: true,
            _permit: permit,
        };
        let limit = session.request_deadline();
        session.conn = Some(session.connect(limit).await?);
        Ok(session)
    }
}

/// Requests of a session without credentials
/// ([`DavConnector::open_anonymous`]): one; it follows no redirect.
pub(crate) const ANONYMOUS_REQUESTS: u32 = 1;

/// Most bytes received in a session without credentials.
pub(crate) const ANONYMOUS_BYTES: u64 = 128 * 1024;

/// The `Authorization` value for Basic: `user:password` in base64, built in
/// zeroized buffers and marked sensitive.
fn basic_auth(user: &str, password: &Secret) -> Result<HeaderValue> {
    if user.is_empty()
        || user.contains(':')
        || user.chars().any(char::is_control)
        || password.expose().contains('\0')
        || password.expose().contains(['\r', '\n'])
    {
        return Err(super::sign_in_refused());
    }
    let mut plain = Zeroizing::new(String::with_capacity(
        user.len() + password.expose().len() + 1,
    ));
    plain.push_str(user);
    plain.push(':');
    plain.push_str(password.expose());
    let mut value = Zeroizing::new(String::from("Basic "));
    base64::engine::general_purpose::STANDARD.encode_string(plain.as_bytes(), &mut value);
    let mut header = HeaderValue::from_str(&value)
        .map_err(|_| Error::Internal("building the DAV sign-in".into()))?;
    header.set_sensitive(true);
    Ok(header)
}

/// The account's mail host as an HTTPS origin, and the checks every address
/// must pass.
#[derive(Debug, Clone)]
pub(crate) struct Endpoint {
    /// As given to the dialer and to TLS: trimmed, no brackets, no trailing
    /// dot.
    host: String,
    port: u16,
    /// `https://host[:port]/`.
    base: url::Url,
}

impl Endpoint {
    pub(crate) fn for_account(config: &AccountConfig, port: u16) -> Result<Self> {
        let invalid = || Error::invalid_config("imap.host", "not a host name or address");
        let host = config.imap.host.trim().trim_end_matches('.');
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        if host.is_empty()
            || host.contains(['/', '\\', '@', '?', '#', ' '])
            || host.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let shown = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let base = url::Url::parse(&format!("https://{shown}:{port}/")).map_err(|_| invalid())?;
        if base.host().is_none()
            || base.path() != "/"
            || !base.username().is_empty()
            || base.port_or_known_default() != Some(port)
        {
            return Err(invalid());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            base,
        })
    }

    /// `path` (one of WeMailIt's own paths) on this origin.
    pub(crate) fn url(&self, path: &str) -> Result<url::Url> {
        let url = self
            .base
            .join(path)
            .map_err(|_| Error::Internal("building a DAV address".into()))?;
        if !self.allows(&url) {
            return Err(Error::Internal("building a DAV address".into()));
        }
        Ok(url)
    }

    /// Whether `url` is on this origin: `https`, the same host and port, no
    /// user name or password, no fragment.
    pub(crate) fn allows(&self, url: &url::Url) -> bool {
        url.scheme() == "https"
            && url.host() == self.base.host()
            && url.port_or_known_default() == Some(self.port)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    }

    /// An `href` from the server, resolved against `base` (the address the
    /// answer came from): `Some` only when it stays on this origin and has
    /// no query.
    pub(crate) fn resolve(&self, base: &url::Url, href: &str) -> Option<url::Url> {
        if href.is_empty() || href.len() > super::MAX_HREF_BYTES {
            return None;
        }
        let url = base.join(href).ok()?;
        // Escaping can make the resolved path longer than the href.
        (self.allows(&url) && url.query().is_none() && url.path().len() <= super::MAX_HREF_BYTES)
            .then_some(url)
    }

    /// The address as shown to the person (`https://host/path`).
    pub(crate) fn shown(&self, path: &str) -> String {
        self.url(path).map_or_else(|_| String::new(), String::from)
    }

    fn authority(&self) -> &str {
        &self.base[url::Position::BeforeHost..url::Position::AfterPort]
    }
}

/// A precondition of a write (`If-Match` / `If-None-Match: *`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // for the rounds that write
pub(crate) enum Condition {
    /// Only if the stored `ETag` is still current.
    IfMatch(String),
    /// Only if nothing is there yet.
    IfNoneMatchAny,
}

/// One request.
#[derive(Debug, Clone)]
pub(crate) struct DavRequest {
    pub method: &'static str,
    pub url: url::Url,
    pub depth: Option<&'static str>,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<&'static str>,
    pub accept: &'static str,
    pub condition: Option<Condition>,
    /// `Schedule-Reply` (RFC 6638 8.1) of a `DELETE` of an attendee's copy:
    /// whether the calendar server tells the organizer (`T`) or not (`F`).
    pub schedule_reply: Option<bool>,
    /// `Destination` of a `MOVE` (RFC 4918 10.3), sent with `Overwrite: F`
    /// so nothing already there is ever written over.
    pub destination: Option<url::Url>,
    /// The largest answer body accepted.
    pub cap: usize,
}

impl DavRequest {
    /// A `PROPFIND` with `body` at `depth`.
    pub(crate) fn propfind(url: url::Url, depth: &'static str, body: Vec<u8>, cap: usize) -> Self {
        Self {
            method: "PROPFIND",
            url,
            depth: Some(depth),
            body: Some(body),
            content_type: Some("application/xml; charset=utf-8"),
            accept: "application/xml, text/xml",
            condition: None,
            schedule_reply: None,
            destination: None,
            cap,
        }
    }

    /// A `REPORT` with `body` at `depth`.
    pub(crate) fn report(url: url::Url, depth: &'static str, body: Vec<u8>, cap: usize) -> Self {
        Self {
            method: "REPORT",
            ..Self::propfind(url, depth, body, cap)
        }
    }

    /// A `GET` of one item.
    pub(crate) fn get(url: url::Url, accept: &'static str, cap: usize) -> Self {
        Self {
            method: "GET",
            url,
            depth: None,
            body: None,
            content_type: None,
            accept,
            condition: None,
            schedule_reply: None,
            destination: None,
            cap,
        }
    }

    /// Whether repeating it on a fresh connection is harmless.
    fn safe(&self) -> bool {
        matches!(self.method, "PROPFIND" | "REPORT" | "GET" | "OPTIONS")
    }
}

/// An answer.
#[derive(Debug, Clone)]
pub(crate) struct DavResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub etag: Option<String>,
    /// The `DAV` header (`OPTIONS`).
    pub dav: Option<String>,
    /// The address that answered (after redirects).
    pub url: url::Url,
    /// A redirect to another host, port or scheme (or one too many) was
    /// refused; `status` is the redirect's and nothing was followed.
    pub redirect_refused: bool,
}

/// What a write did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // for the rounds that write
pub(crate) enum WriteOutcome {
    /// Done; the new `ETag` when the server sent one.
    Done { etag: Option<String> },
    /// The precondition failed (`412`): changed on the server.
    Changed,
    /// Not there (`404`, `410`).
    Gone,
}

/// What a `MOVE` answer means (review M1): only what the answer proves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveOutcome {
    /// `201` or `204` (or a `207` whose one answer is one of them): moved.
    Moved,
    /// `412`: the item changed on the server, or something is already at
    /// the destination (`Overwrite: F`).
    Precondition,
    /// `404`, `410`: the item, or the place it goes, is not there; which is
    /// not known until both are read again.
    NotFound,
    /// The server said no (nothing moved).
    Refused(MoveRefusal),
    /// Not known whether it moved (`5xx` other than `501`/`502`/`507`, a
    /// `207` that cannot be read, any other answer); the status code.
    Unknown(u16),
}

/// Why a `MOVE` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveRefusal {
    /// `401`: the sign-in was refused.
    SignIn,
    /// `403`: not allowed.
    Forbidden,
    /// A redirect (never followed for a change).
    Redirect,
    /// `405`, `409`, `415`, `501`, `502`, `507` or another `4xx`: the server
    /// does not move it (the status code).
    NotSupported(u16),
}

/// The meaning of a `MOVE` answer with `status` and `body`.
pub(crate) fn move_outcome(status: u16, body: &[u8]) -> MoveOutcome {
    match status {
        201 | 204 => MoveOutcome::Moved,
        207 => {
            // One answer inside, for the one item moved.
            let inner: Vec<u16> = super::xml::multistatus(body).map_or_else(
                |_| Vec::new(),
                |m| m.responses.iter().filter_map(|r| r.status).collect(),
            );
            match inner.as_slice() {
                [one] if *one != 207 => move_outcome(*one, &[]),
                _ => MoveOutcome::Unknown(207),
            }
        }
        412 => MoveOutcome::Precondition,
        404 | 410 => MoveOutcome::NotFound,
        401 => MoveOutcome::Refused(MoveRefusal::SignIn),
        403 => MoveOutcome::Refused(MoveRefusal::Forbidden),
        300..=399 => MoveOutcome::Refused(MoveRefusal::Redirect),
        400..=499 | 501 | 502 | 507 => MoveOutcome::Refused(MoveRefusal::NotSupported(status)),
        status => MoveOutcome::Unknown(status),
    }
}

/// Ends the connection task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One open HTTP/1.1 connection.
struct Conn {
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    _driver: AbortOnDrop,
    /// Whether a request already went over it (a failure before its answer
    /// may be the server closing an idle connection).
    used: bool,
}

/// Signed-in access to an account's DAV service for one operation.
pub(crate) struct DavSession {
    connector: DavConnector,
    endpoint: Endpoint,
    mail_host: String,
    mail_port: u16,
    /// HTTP Basic; `None` for a session that sends no credentials.
    auth: Option<HeaderValue>,
    conn: Option<Conn>,
    deadline: Instant,
    bytes_left: u64,
    requests_left: u32,
    /// Whether same-host redirects are followed (not by a session without
    /// credentials).
    follow_redirects: bool,
    _permit: Option<ConnectionPermit>,
}

impl std::fmt::Debug for DavSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DavSession")
            .field("connected", &self.conn.is_some())
            .finish_non_exhaustive()
    }
}

/// A transport failure: the service is unavailable rather than wrong.
fn transport(err: Error) -> Error {
    Error::connect("DAV")(err)
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Whether a redirect answering `method` may be followed: reads only.
fn follows_redirects(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS" | "PROPFIND" | "REPORT")
}

/// The text of the [`Error::Protocol`] for a compressed answer.
pub(crate) const ANSWER_COMPRESSED: &str =
    "the DAV server sent a compressed answer, which WeMailIt does not read";

/// The text of the [`Error::Protocol`] for a redirected change.
pub(crate) const WRITE_REDIRECTED: &str =
    "the DAV server sent a change to another address, which WeMailIt does not follow";

/// A change (`PUT`, `DELETE`) answered with a redirect: refused, never
/// followed.
pub(crate) fn write_redirected() -> Error {
    Error::Protocol(WRITE_REDIRECTED.into())
}

/// Whether the `Content-Encoding` fields of an answer name anything other
/// than `identity` (WeMailIt asks for `identity` and reads nothing else).
fn encoded(headers: &hyper::HeaderMap) -> bool {
    headers.get_all(header::CONTENT_ENCODING).iter().any(|v| {
        v.to_str().map_or(true, |v| {
            v.split(',')
                .map(str::trim)
                .any(|c| !c.is_empty() && !c.eq_ignore_ascii_case("identity"))
        })
    })
}

impl DavSession {
    pub(crate) fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The end of a request started now: its own limit or the operation's
    /// deadline, whichever is first.
    fn request_deadline(&self) -> Instant {
        (Instant::now() + self.connector.times.request).min(self.deadline)
    }

    fn out_of_time() -> Error {
        Error::Timeout("the calendar and contacts service took too long")
    }

    async fn connect(&self, deadline: Instant) -> Result<Conn> {
        let times = self.connector.times;
        let limit = deadline
            .saturating_duration_since(Instant::now())
            .min(times.connect);
        let tcp = self
            .connector
            .dialer
            .connect_dav(
                &self.endpoint.host,
                self.endpoint.port,
                &self.mail_host,
                self.mail_port,
                limit,
            )
            .await
            .map_err(transport)?;
        let limit = deadline
            .saturating_duration_since(Instant::now())
            .min(times.connect);
        let tls = handshake(&self.connector.tls, &self.endpoint.host, tcp, limit)
            .await
            .map_err(transport)?;
        let (sender, conn) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(MAX_HEAD_BYTES)
            .max_headers(MAX_HEADERS)
            .handshake::<_, Full<Bytes>>(TokioIo::new(tls))
            .await
            .map_err(|_| {
                transport(Error::Io {
                    context: "starting HTTP with the DAV server",
                    message: "the connection failed".into(),
                })
            })?;
        let driver = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));
        Ok(Conn {
            sender,
            _driver: driver,
            used: false,
        })
    }

    /// Sends `request`, following at most [`MAX_REDIRECTS`] redirects (`301`,
    /// `302`, `303`, `307`, `308`) when they stay on the same host and port
    /// over HTTPS; the same method and body go to the new address. A
    /// redirect anywhere else (another host, port or scheme, a user name in
    /// it), or one too many, is not followed: the answer comes back with
    /// [`DavResponse::redirect_refused`], and nothing was sent there. A
    /// session without credentials ([`DavConnector::open_anonymous`]) follows
    /// no redirect at all.
    ///
    /// Only reads are ever redirected (`GET`, `HEAD`, `OPTIONS`, `PROPFIND`,
    /// `REPORT`): a redirect answering any other method (`PUT`, `DELETE`) is
    /// never followed and fails with [`write_redirected`], so a change is
    /// never sent to an address the person did not choose.
    pub(crate) async fn send(&mut self, request: DavRequest) -> Result<DavResponse> {
        let mut url = request.url.clone();
        for hop in 0..=MAX_REDIRECTS {
            let (response, location) = self.exchange(&request, &url).await?;
            if !is_redirect(response.status) {
                return Ok(response);
            }
            if !follows_redirects(request.method) {
                tracing::debug!(
                    method = request.method,
                    status = response.status,
                    "DAV: redirect of a change refused"
                );
                return Err(write_redirected());
            }
            let next = location
                .filter(|l| l.len() <= super::MAX_HREF_BYTES)
                .and_then(|l| url.join(&l).ok())
                .filter(|n| self.endpoint.allows(n));
            match next {
                Some(next) if hop < MAX_REDIRECTS && self.follow_redirects => {
                    tracing::debug!(status = response.status, "DAV: redirect followed");
                    url = next;
                }
                _ => {
                    tracing::debug!(status = response.status, "DAV: redirect refused");
                    return Ok(DavResponse {
                        redirect_refused: true,
                        body: Vec::new(),
                        ..response
                    });
                }
            }
        }
        Err(Error::Internal("DAV redirect loop".into()))
    }

    /// One request and its answer, without following redirects; also the
    /// `Location` of a redirect.
    async fn exchange(
        &mut self,
        request: &DavRequest,
        url: &url::Url,
    ) -> Result<(DavResponse, Option<String>)> {
        if !self.endpoint.allows(url) {
            return Err(Error::Internal("a DAV address off the mail host".into()));
        }
        if self.requests_left == 0 {
            return Err(Error::TooMany(
                "The calendar and contacts service needed more requests than WeMailIt makes at once"
                    .into(),
            ));
        }
        self.requests_left -= 1;
        if Instant::now() >= self.deadline {
            return Err(Self::out_of_time());
        }
        let deadline = self.request_deadline();
        let mut retried = false;
        loop {
            let reused = match &self.conn {
                Some(conn) if !conn.sender.is_closed() => conn.used,
                _ => {
                    self.conn = None;
                    self.conn = Some(self.connect(deadline).await?);
                    false
                }
            };
            match self.round_trip(request, url, deadline).await {
                Err(Retry) if reused && !retried && request.safe() => {
                    // The server closed a connection that was idle: once
                    // more, on a new one.
                    self.conn = None;
                    retried = true;
                }
                Err(Retry) => {
                    self.conn = None;
                    return Err(transport(Error::Io {
                        context: "talking to the DAV server",
                        message: "the connection broke".into(),
                    }));
                }
                Ok(result) => return result,
            }
        }
    }

    /// Sends over the current connection. `Err(Retry)` when the connection
    /// failed before any answer arrived.
    async fn round_trip(
        &mut self,
        request: &DavRequest,
        url: &url::Url,
        deadline: Instant,
    ) -> std::result::Result<Result<(DavResponse, Option<String>)>, Retry> {
        let times = self.connector.times;
        let Some(conn) = self.conn.as_mut() else {
            return Err(Retry);
        };
        conn.used = true;
        match tokio::time::timeout_at(deadline, conn.sender.ready()).await {
            Err(_) => return Ok(Err(self.timed_out())),
            Ok(Err(_)) => return Err(Retry),
            Ok(Ok(())) => {}
        }
        let built = match self.build(request, url) {
            Ok(built) => built,
            Err(e) => return Ok(Err(e)),
        };
        let Some(conn) = self.conn.as_mut() else {
            return Err(Retry);
        };
        let head_deadline = (Instant::now() + times.head).min(deadline);
        let response =
            match tokio::time::timeout_at(head_deadline, conn.sender.send_request(built)).await {
                Err(_) => return Ok(Err(self.timed_out())),
                Ok(Err(e)) if e.is_canceled() || e.is_closed() || e.is_incomplete_message() => {
                    return Err(Retry)
                }
                Ok(Err(_)) => {
                    self.conn = None;
                    return Ok(Err(transport(Error::Io {
                        context: "talking to the DAV server",
                        message: "the server's answer could not be read".into(),
                    })));
                }
                Ok(Ok(response)) => response,
            };
        let status = response.status().as_u16();
        let headers = response.headers();
        if encoded(headers) {
            // Its body is never read: the connection cannot be used again.
            self.conn = None;
            tracing::debug!(
                method = request.method,
                status,
                "DAV: compressed answer refused"
            );
            return Ok(Err(Error::Protocol(ANSWER_COMPRESSED.into())));
        }
        let etag = headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| super::opaque(v, super::MAX_ETAG_BYTES));
        let location = headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let dav = headers
            .get("dav")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| super::opaque(v, 1024));
        let cap = if is_redirect(status) {
            REDIRECT_BODY
        } else {
            request.cap
        };
        tracing::debug!(method = request.method, status, "DAV request");
        let body = match self.read_body(response, cap, deadline).await {
            Ok(body) => body,
            Err(e) => {
                self.conn = None;
                if is_redirect(status) {
                    // The redirect itself is what counts; its body is not.
                    Vec::new()
                } else {
                    return Ok(Err(e));
                }
            }
        };
        Ok(Ok((
            DavResponse {
                status,
                body,
                etag,
                dav,
                url: url.clone(),
                redirect_refused: false,
            },
            location,
        )))
    }

    /// The error for a request that ran out of time: the operation's
    /// deadline, or this request's own limits (no answer: a transport
    /// state). The connection is dropped either way.
    fn timed_out(&mut self) -> Error {
        self.conn = None;
        if Instant::now() >= self.deadline {
            Self::out_of_time()
        } else {
            transport(Error::Timeout("waiting for the DAV server's answer"))
        }
    }

    fn build(&self, request: &DavRequest, url: &url::Url) -> Result<Request<Full<Bytes>>> {
        let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| Error::Internal("DAV method".into()))?;
        let mut builder = Request::builder()
            .method(method)
            .uri(if target.is_empty() { "/" } else { target })
            .header(header::HOST, self.endpoint.authority());
        if let Some(auth) = &self.auth {
            builder = builder.header(header::AUTHORIZATION, auth.clone());
        }
        builder = builder
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, request.accept)
            .header(header::ACCEPT_ENCODING, "identity");
        if let Some(depth) = request.depth {
            builder = builder.header("Depth", depth);
        }
        if let Some(content_type) = request.content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        match &request.condition {
            Some(Condition::IfMatch(etag)) => {
                builder = builder.header(
                    header::IF_MATCH,
                    HeaderValue::from_str(etag)
                        .map_err(|_| Error::invalid_config("etag", "not a valid ETag"))?,
                );
            }
            Some(Condition::IfNoneMatchAny) => {
                builder = builder.header(header::IF_NONE_MATCH, "*");
            }
            None => {}
        }
        if let Some(reply) = request.schedule_reply {
            builder = builder.header("Schedule-Reply", if reply { "T" } else { "F" });
        }
        if let Some(destination) = &request.destination {
            builder = builder
                .header(
                    "Destination",
                    HeaderValue::from_str(destination.as_str())
                        .map_err(|_| Error::Internal("DAV destination".into()))?,
                )
                .header("Overwrite", "F");
        }
        builder
            .body(Full::new(Bytes::from(
                request.body.clone().unwrap_or_default(),
            )))
            .map_err(|_| Error::Internal("building a DAV request".into()))
    }

    /// Reads an answer's body: at most `cap` bytes and what the operation's
    /// budget has left, counted as it streams in.
    async fn read_body(
        &mut self,
        response: hyper::Response<hyper::body::Incoming>,
        cap: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        let too_large = || Error::TooMany(ANSWER_TOO_LARGE.into());
        let declared = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|n| n > u64::try_from(cap).unwrap_or(u64::MAX)) {
            self.conn = None;
            return Err(too_large());
        }
        let idle = self.connector.times.idle;
        let mut body = response.into_body();
        let mut data = Vec::new();
        loop {
            let wait = (Instant::now() + idle).min(deadline);
            let Ok(next) = tokio::time::timeout_at(wait, body.frame()).await else {
                return Err(self.timed_out());
            };
            match next {
                None => break,
                Some(Err(_)) => {
                    self.conn = None;
                    return Err(transport(Error::Io {
                        context: "reading the DAV server's answer",
                        message: "the connection broke".into(),
                    }));
                }
                Some(Ok(frame)) => {
                    let Some(chunk) = frame.data_ref() else {
                        continue;
                    };
                    let n = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
                    // The rest of the answer is never read: the connection
                    // cannot be used again.
                    if data.len().saturating_add(chunk.len()) > cap {
                        self.conn = None;
                        return Err(too_large());
                    }
                    if n > self.bytes_left {
                        self.conn = None;
                        return Err(Error::TooMany(
                            "The calendar and contacts service sent more than WeMailIt reads \
                             at once"
                                .into(),
                        ));
                    }
                    self.bytes_left -= n;
                    data.extend_from_slice(chunk);
                }
            }
        }
        if let Some(conn) = self.conn.as_mut() {
            conn.used = true;
        }
        Ok(data)
    }

    /// Writes `body` to `url` under `condition` (for the rounds that write;
    /// unused in round one).
    #[allow(dead_code)]
    pub(crate) async fn put(
        &mut self,
        url: url::Url,
        body: Vec<u8>,
        content_type: &'static str,
        condition: Condition,
    ) -> Result<WriteOutcome> {
        let response = self.send_put(url, body, content_type, condition).await?;
        write_outcome("PUT", &response)
    }

    /// [`Self::put`] of a new item in a format the server may not take:
    /// `Err(status)` when it answers `403`, `415` or `422` (the format
    /// refused), so the caller can write it in another format.
    pub(crate) async fn put_format(
        &mut self,
        url: url::Url,
        body: Vec<u8>,
        content_type: &'static str,
        condition: Condition,
    ) -> Result<std::result::Result<WriteOutcome, u16>> {
        let response = self.send_put(url, body, content_type, condition).await?;
        if matches!(response.status, 403 | 415 | 422) {
            return Ok(Err(response.status));
        }
        write_outcome("PUT", &response).map(Ok)
    }

    async fn send_put(
        &mut self,
        url: url::Url,
        body: Vec<u8>,
        content_type: &'static str,
        condition: Condition,
    ) -> Result<DavResponse> {
        self.send(DavRequest {
            method: "PUT",
            url,
            depth: None,
            body: Some(body),
            content_type: Some(content_type),
            accept: "*/*",
            condition: Some(condition),
            schedule_reply: None,
            destination: None,
            cap: super::MAX_SMALL_BYTES,
        })
        .await
    }

    /// Deletes `url` if its `ETag` is still `etag` (for the rounds that
    /// write; unused in round one).
    #[allow(dead_code)]
    pub(crate) async fn delete(&mut self, url: url::Url, etag: String) -> Result<WriteOutcome> {
        self.delete_with(url, etag, None).await
    }

    /// [`Self::delete`] with `Schedule-Reply` (RFC 6638 8.1): whether the
    /// calendar server tells the organizer that an attendee deleted their
    /// copy (`None`: the header is not sent).
    pub(crate) async fn delete_with(
        &mut self,
        url: url::Url,
        etag: String,
        schedule_reply: Option<bool>,
    ) -> Result<WriteOutcome> {
        let response = self
            .send(DavRequest {
                method: "DELETE",
                url,
                depth: None,
                body: None,
                content_type: None,
                accept: "*/*",
                condition: Some(Condition::IfMatch(etag)),
                schedule_reply,
                destination: None,
                cap: super::MAX_SMALL_BYTES,
            })
            .await?;
        write_outcome("DELETE", &response)
    }

    /// `MOVE`s the item at `from` to `to` (RFC 4918 9.9) if its `ETag` is
    /// still `etag`, with `Overwrite: F`: never over something already at
    /// `to`. Never retried, never redirected.
    pub(crate) async fn move_item(
        &mut self,
        from: url::Url,
        to: url::Url,
        etag: String,
    ) -> Result<MoveOutcome> {
        let sent = self
            .send(DavRequest {
                method: "MOVE",
                url: from,
                depth: None,
                body: None,
                content_type: None,
                accept: "*/*",
                condition: Some(Condition::IfMatch(etag)),
                schedule_reply: None,
                destination: Some(to),
                cap: super::MAX_SMALL_BYTES,
            })
            .await;
        let response = match sent {
            Ok(response) => response,
            // A redirect of a change is never followed: nothing moved.
            Err(Error::Protocol(text)) if text == WRITE_REDIRECTED => {
                return Ok(MoveOutcome::Refused(MoveRefusal::Redirect))
            }
            Err(e) => return Err(e),
        };
        if response.redirect_refused {
            return Ok(MoveOutcome::Refused(MoveRefusal::Redirect));
        }
        Ok(move_outcome(response.status, &response.body))
    }

    /// `OPTIONS` of `url`: the classes in its `DAV` header
    /// (`calendar-access`, `addressbook` …).
    #[allow(dead_code)]
    pub(crate) async fn options(&mut self, url: url::Url) -> Result<Vec<String>> {
        let response = self
            .send(DavRequest {
                method: "OPTIONS",
                url,
                depth: None,
                body: None,
                content_type: None,
                accept: "*/*",
                condition: None,
                schedule_reply: None,
                destination: None,
                cap: super::MAX_SMALL_BYTES,
            })
            .await?;
        check_status("OPTIONS", &response, &[200, 204])?;
        Ok(response
            .dav
            .unwrap_or_default()
            .split(',')
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty())
            .collect())
    }
}

/// The connection failed before any answer: worth one more try on a fresh
/// connection.
struct Retry;

/// The outcome of a `PUT` or `DELETE`.
fn write_outcome(command: &'static str, response: &DavResponse) -> Result<WriteOutcome> {
    match response.status {
        200..=299 => Ok(WriteOutcome::Done {
            etag: response.etag.clone(),
        }),
        412 => Ok(WriteOutcome::Changed),
        404 | 410 => Ok(WriteOutcome::Gone),
        401 | 403 => Err(super::sign_in_refused()),
        _ => Err(refused(command, response)),
    }
}

/// An answer with an unexpected status: the method and the status code
/// only, never the server's text.
pub(crate) fn refused(command: &'static str, response: &DavResponse) -> Error {
    if response.redirect_refused {
        return Error::Protocol(
            "the DAV server sent the request to another address, which WeMailIt does not follow"
                .into(),
        );
    }
    Error::CommandFailed {
        command,
        code: Some(response.status.to_string()),
        reason: String::new(),
    }
}

/// `Ok` for one of `expected`; the sign-in refusal for `401`/`403`; else
/// [`refused`].
pub(crate) fn check_status(
    command: &'static str,
    response: &DavResponse,
    expected: &[u16],
) -> Result<()> {
    if response.redirect_refused {
        return Err(refused(command, response));
    }
    if expected.contains(&response.status) {
        return Ok(());
    }
    if matches!(response.status, 401 | 403) {
        return Err(super::sign_in_refused());
    }
    Err(refused(command, response))
}

/// The TLS handshake, verifying the certificate for `host`, telling a
/// server that does not speak TLS ([`Error::Insecure`]) from a failed
/// verification or handshake ([`Error::Tls`]) and a broken connection.
async fn handshake(
    tls: &TlsConfigCache,
    host: &str,
    tcp: TcpStream,
    limit: Duration,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let config = tls.config()?;
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|_| Error::invalid_config("imap.host", "not a valid DNS name or IP address"))?;
    let connecting = tokio_rustls::TlsConnector::from(config).connect(name, tcp);
    match tokio::time::timeout(limit, connecting).await {
        Err(_) => Err(Error::Timeout("negotiating TLS")),
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(e)) if tls.typed => Err(crate::tls::typed_failure(&e)),
        Ok(Err(e)) => {
            let inner = e
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>());
            Err(match inner {
                Some(
                    rustls::Error::InvalidMessage(_)
                    | rustls::Error::InappropriateMessage { .. }
                    | rustls::Error::InappropriateHandshakeMessage { .. },
                ) => Error::Insecure("the server did not answer with TLS on the DAV port".into()),
                Some(other) => Error::Tls(other.to_string()),
                None if e.kind() == std::io::ErrorKind::InvalidData => {
                    Error::Insecure("the server did not answer with TLS on the DAV port".into())
                }
                None => Error::io("negotiating TLS", &e),
            })
        }
    }
}
