//! Subscribed calendars: fetching the address a person subscribed to
//! (calendar-next.html, decision 12). The engine fetches it itself: the
//! WeMailIt server for the web client, the desktop app's own engine for the
//! desktop, never the browser and never the mail server.
//!
//! An address chosen by a person makes the engine fetch something on their
//! behalf, so the same rules as Load Images ([`crate::remote_images`]) hold,
//! and stricter ones:
//!
//! 1. only `https`, on port 443 ([`crate::calendar::subscribe::FEED_PORT`]),
//!    with a plain host name or address and no user name or password
//!    (checked again on every redirect);
//! 2. the host is looked up **once** (within the DNS time) and refused when
//!    **any** address is not a public unicast address, as the mail engine's
//!    `server` connect policy classifies them ([`crate::net::classify`]):
//!    loopback, private, link-local, shared (CGNAT), multicast, broadcast,
//!    unspecified, documentation and other reserved ranges, cloud metadata
//!    addresses and platform service networks, and the IPv6 forms that embed
//!    such an IPv4 address; on the server also every address of the
//!    operator's deny list (`WEMAILIT_IMAGES_DENY`, the one list of refusals
//!    for every fetch WeMailIt makes for a person). The administrator's
//!    allow-list for mail servers never opens anything here;
//! 3. the engine connects to an address it checked, and checks that the
//!    peer is exactly that address (no second lookup: DNS rebinding cannot
//!    change the target); the certificate and name are verified against the
//!    platform trust store;
//! 4. `GET` with only `Host`, `User-Agent: WeMailIt`, `Accept`,
//!    `Accept-Encoding: identity`, `Connection: close`, and the last
//!    answer's `ETag` / `Last-Modified` (so an unchanged calendar is not sent
//!    again): no cookie, no `Referer`, no `Authorization`, nothing that names
//!    the person;
//! 5. at most [`MAX_REDIRECTS`] redirects, each checked again from step 1
//!    (an `http` one is refused);
//! 6. everything within [`TIME_LIMIT`] (20 seconds), and a body that pauses
//!    or comes too slowly is stopped early;
//! 7. at most [`MAX_BYTES`] (5 MB), counted while the body streams in (a
//!    larger `Content-Length` stops it at once, but is never trusted to be
//!    the size); the declared type is not trusted: what comes back is read
//!    as a calendar file ([`crate::calendar::file`]) or refused.
//!
//! At most [`FETCHES_AT_ONCE`] fetches run in the engine, one per person at
//! a time; a fetch that would wait longer than a moment is busy, and nothing
//! is asked of the site.
//!
//! Failures are logged at debug level with the host only: never the path or
//! query of an address (it may hold a private key), never what the site
//! answered.
//!
//! The same fetcher, with the same rules 1 to 6 and a smaller size and time
//! ([`FeedFetcher::fetch_document`]), reads the mail settings a domain
//! publishes for account setup ([`crate::autoconfig`]): one fetcher for every
//! address WeMailIt fetches on a person's behalf. There a redirect is also
//! followed only within a scope the caller gives (the address's domain), and
//! the address that answered is returned; and
//! [`FeedFetcher::host_addresses`] judges a suggested server's addresses by
//! the same rule without connecting to them.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::{header, Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::autoconfig::HostAddresses;
use crate::calendar::subscribe::{FeedProblem, FEED_PORT};
use crate::net::{classify, AddressClass, PictureDenyList, Resolver};
use crate::remote_images::{connect, target, too_slow, AbortOnDrop, Rules, MAX_RESPONSE_HEAD};
use crate::tls::{Io, TlsConfigCache};

/// Time limit of one fetch, redirects included (decision 12).
pub const TIME_LIMIT: Duration = Duration::from_secs(20);
/// Most bytes of one answer (decision 12).
pub const MAX_BYTES: usize = crate::calendar::file::MAX_FILE_BYTES;
/// Most redirects followed (decision 12).
pub const MAX_REDIRECTS: usize = 3;
/// Fetches running at once, engine-wide.
pub const FETCHES_AT_ONCE: usize = 8;
/// How long a fetch waits for one of [`FETCHES_AT_ONCE`] before it is busy.
pub const SLOT_WAIT: Duration = Duration::from_secs(2);
/// The `User-Agent` of every request: the same for everyone.
pub const USER_AGENT: &str = "WeMailIt";
/// The `Accept` of every request.
const ACCEPT: &str = "text/calendar, text/plain;q=0.5, */*;q=0.1";
/// Longest `ETag` or `Last-Modified` kept to send back.
const MAX_VALIDATOR_BYTES: usize = 256;

/// Whether `ip` is a public unicast address: the only kind a calendar is
/// fetched from (see the module docs).
pub fn public_address(ip: IpAddr) -> bool {
    classify(ip.to_canonical()) == AddressClass::Public
}

/// What the last good answer said of its version, sent back so an unchanged
/// calendar is answered `304 Not Modified`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// What a fetch brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fetched {
    /// The calendar, with its version.
    Body(Vec<u8>, Validators),
    /// Unchanged since the version sent.
    NotModified,
}

enum Answer {
    Body(Vec<u8>, Validators),
    NotModified,
    Redirect(url::Url),
}

/// Where a fetch ended after its redirects.
enum Followed {
    /// A `200`: the body, its version and the address that answered it.
    Body(Vec<u8>, Validators, url::Url),
    NotModified,
    /// A redirect the caller's scope refused (it was not followed).
    LeftScope,
}

/// What [`FeedFetcher::fetch_document`] brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Document {
    /// The body, and the address that answered it (after any redirects).
    Body(Vec<u8>, url::Url),
    /// A redirect led outside the scope the caller gave; it was not
    /// followed (nothing was asked of that address).
    RedirectRefused,
}

/// Which redirect targets a fetch may follow (each is checked under every
/// rule of the module docs as well).
pub(crate) type RedirectScope<'a> = &'a (dyn Fn(&url::Url) -> bool + Sync);

/// What one fetch asks for: the `Accept` sent, the most bytes read, the
/// time limit of the whole fetch (redirects included), and what is fetched
/// (for the debug log).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ask {
    pub accept: &'static str,
    pub max_bytes: usize,
    pub time_limit: Duration,
    pub what: &'static str,
}

/// Fetches subscribed calendars under the rules of the module docs. One per
/// engine.
#[derive(Debug)]
pub(crate) struct FeedFetcher {
    tls: TlsConfigCache,
    resolver: Resolver,
    /// Tests only (never set by configuration, absent from release builds):
    /// loopback addresses on exactly this port are allowed, and the port
    /// too, so a test serves calendars from a local listener. Every other
    /// address and port stays refused.
    #[cfg(any(test, feature = "test-support"))]
    loopback_port: Option<u16>,
    deny: PictureDenyList,
    rules: Rules,
    time_limit: Duration,
    max_bytes: usize,
    slots: Arc<Semaphore>,
}

impl Default for FeedFetcher {
    fn default() -> Self {
        Self {
            tls: TlsConfigCache::default(),
            resolver: Resolver::default(),
            #[cfg(any(test, feature = "test-support"))]
            loopback_port: None,
            deny: PictureDenyList::default(),
            rules: Rules::default(),
            time_limit: TIME_LIMIT,
            max_bytes: MAX_BYTES,
            slots: Arc::new(Semaphore::new(FETCHES_AT_ONCE)),
        }
    }
}

impl FeedFetcher {
    /// A fetcher for tests: the given TLS configuration (or the platform's),
    /// resolver, and one loopback port allowed.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn for_tests(
        tls: Option<Arc<rustls::ClientConfig>>,
        resolver: Resolver,
        loopback_port: Option<u16>,
    ) -> Self {
        Self {
            tls: tls.map_or_else(TlsConfigCache::default, |c| {
                TlsConfigCache::new(crate::tls::TlsSource::Fixed(c))
            }),
            resolver,
            loopback_port,
            ..Self::default()
        }
    }

    /// This fetcher with other times and sizes (tests).
    #[cfg(test)]
    pub(crate) fn with_limits(
        mut self,
        rules: Rules,
        time_limit: Duration,
        max_bytes: usize,
    ) -> Self {
        self.rules = rules;
        self.time_limit = time_limit;
        self.max_bytes = max_bytes;
        self
    }

    /// This fetcher, also refusing every address of `deny`.
    pub(crate) fn with_deny(mut self, deny: PictureDenyList) -> Self {
        self.deny = deny;
        self
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn test_port(&self, port: u16) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.loopback_port == Some(port)
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            let _ = port;
            false
        }
    }

    fn port_allowed(&self, port: u16) -> bool {
        port == FEED_PORT || self.test_port(port)
    }

    fn address_allowed(&self, ip: IpAddr, port: u16) -> bool {
        if self.deny.contains(ip) {
            return false;
        }
        if self.test_port(port) && ip.to_canonical().is_loopback() {
            return true;
        }
        port == FEED_PORT && public_address(ip)
    }

    /// Checks and normalises an address the person typed
    /// ([`crate::calendar::subscribe::normalize_address`], with this
    /// fetcher's port and address rules).
    pub(crate) fn normalize(&self, text: &str) -> Result<url::Url, FeedProblem> {
        crate::calendar::subscribe::normalize_address_with(
            text,
            |port| self.port_allowed(port),
            |ip, port| self.address_allowed(ip, port),
        )
    }

    /// Waits a moment for one of the engine's fetch slots.
    pub(crate) async fn slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit, FeedProblem> {
        tokio::time::timeout(SLOT_WAIT, self.slots.clone().acquire_owned())
            .await
            .map_err(|_| FeedProblem::Busy)?
            .map_err(|_| FeedProblem::Busy)
    }

    /// Fetches `url` (already checked by
    /// [`crate::calendar::subscribe::normalize_address`]), sending
    /// `validators`, following at most [`MAX_REDIRECTS`] redirects, within
    /// [`TIME_LIMIT`].
    pub(crate) async fn fetch(
        &self,
        url: &url::Url,
        validators: &Validators,
    ) -> Result<Fetched, FeedProblem> {
        let ask = Ask {
            accept: ACCEPT,
            max_bytes: self.max_bytes,
            time_limit: self.time_limit,
            what: "calendar",
        };
        match self.fetch_with(url, validators, ask, &|_| true).await? {
            Followed::Body(bytes, v, _) => Ok(Fetched::Body(bytes, v)),
            Followed::NotModified => Ok(Fetched::NotModified),
            // Every redirect is in scope for a calendar.
            Followed::LeftScope => Err(FeedProblem::NotAllowed),
        }
    }

    /// Fetches `url` (checked by [`FeedFetcher::normalize`]) under every rule
    /// of the module docs, but with `ask`'s `Accept`, size and time (each at
    /// most this fetcher's own), never a version sent, and only redirects
    /// `scope` allows followed: the body of a `200` and the address that
    /// answered it, or the problem.
    pub(crate) async fn fetch_document(
        &self,
        url: &url::Url,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Document, FeedProblem> {
        let ask = Ask {
            max_bytes: ask.max_bytes.min(self.max_bytes),
            time_limit: ask.time_limit.min(self.time_limit),
            ..ask
        };
        match self
            .fetch_with(url, &Validators::default(), ask, scope)
            .await?
        {
            Followed::Body(bytes, _, at) => Ok(Document::Body(bytes, at)),
            // Nothing was sent, so nothing can be unchanged.
            Followed::NotModified => Err(FeedProblem::Refused),
            Followed::LeftScope => Ok(Document::RedirectRefused),
        }
    }

    /// What the addresses of `host` are, looked up once within the DNS time
    /// and judged as a fetch would judge them (public only, and never one of
    /// the operator's deny list), **without connecting**: for a host a
    /// person is about to be offered, not fetched from here. The test
    /// loopback exception does not apply.
    pub(crate) async fn host_addresses(&self, host: &str) -> HostAddresses {
        let found = match tokio::time::timeout(self.rules.dns, self.resolver.resolve(host, 0)).await
        {
            Ok(Ok(found)) if !found.is_empty() => found,
            _ => return HostAddresses::NotFound,
        };
        if found
            .iter()
            .all(|a| !self.deny.contains(a.ip()) && public_address(a.ip()))
        {
            HostAddresses::Public
        } else {
            tracing::debug!(host = %host, "fetch: a suggested host is not public");
            HostAddresses::NotPublic
        }
    }

    /// The loopback port a test's fetcher allows (`None` in every release
    /// build): what a lookup that builds its own addresses must put in them.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    pub(crate) fn test_loopback_port(&self) -> Option<u16> {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.loopback_port
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            None
        }
    }

    async fn fetch_with(
        &self,
        url: &url::Url,
        validators: &Validators,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Followed, FeedProblem> {
        let deadline = Instant::now() + ask.time_limit;
        tokio::time::timeout_at(deadline, self.follow(url.clone(), validators, ask, scope))
            .await
            .unwrap_or_else(|_| {
                tracing::debug!(
                    what = ask.what,
                    host = url.host_str().unwrap_or(""),
                    "fetch: no answer in time"
                );
                Err(FeedProblem::TimedOut)
            })
    }

    async fn follow(
        &self,
        mut url: url::Url,
        validators: &Validators,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Followed, FeedProblem> {
        for hop in 0..=MAX_REDIRECTS {
            match self.request(&url, validators, ask).await? {
                Answer::Body(bytes, v) => return Ok(Followed::Body(bytes, v, url)),
                Answer::NotModified => return Ok(Followed::NotModified),
                Answer::Redirect(next) => {
                    if hop == MAX_REDIRECTS {
                        tracing::debug!(
                            what = ask.what,
                            host = url.host_str().unwrap_or(""),
                            "fetch: too many redirects"
                        );
                        return Err(FeedProblem::TooManyRedirects);
                    }
                    if !scope(&next) {
                        tracing::debug!(
                            what = ask.what,
                            host = url.host_str().unwrap_or(""),
                            "fetch: a redirect out of scope was not followed"
                        );
                        return Ok(Followed::LeftScope);
                    }
                    url = next;
                }
            }
        }
        Err(FeedProblem::TooManyRedirects)
    }

    /// The addresses of `host`, looked up once within the DNS time; refused
    /// when any of them is not allowed (all or nothing).
    async fn checked_addresses(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<std::net::SocketAddr>, FeedProblem> {
        let mut addrs =
            match tokio::time::timeout(self.rules.dns, self.resolver.resolve(host, port)).await {
                Err(_) => return Err(FeedProblem::TimedOut),
                Ok(found) => found.map_err(|_| FeedProblem::Unreachable)?,
            };
        let mut seen = std::collections::BTreeSet::new();
        addrs.retain(|a| seen.insert(*a));
        if addrs.is_empty() {
            return Err(FeedProblem::Unreachable);
        }
        // All or nothing: one refused address refuses the host. Answered
        // as a site that does not answer, never "private" (security review
        // L1): what an internal name resolves to is not told to anyone
        // trying names; the true reason is in the debug log only.
        if addrs.iter().any(|a| !self.address_allowed(a.ip(), port)) {
            tracing::debug!(host = %host, "fetch: address refused (not public)");
            return Err(FeedProblem::Unreachable);
        }
        Ok(addrs)
    }

    async fn request(
        &self,
        url: &url::Url,
        validators: &Validators,
        ask: Ask,
    ) -> Result<Answer, FeedProblem> {
        let what = ask.what;
        if url.scheme() != "https" {
            tracing::debug!(
                what,
                host = url.host_str().unwrap_or(""),
                "fetch: not https"
            );
            return Err(FeedProblem::NotHttps);
        }
        let (host, port) = target(url).ok_or(FeedProblem::NotAllowed)?;
        if !self.port_allowed(port) {
            tracing::debug!(what, host = %host, port, "fetch: port refused");
            return Err(FeedProblem::NotAllowed);
        }
        let addrs = self.checked_addresses(&host, port).await?;
        let tcp = connect(&addrs, self.rules.connect)
            .await
            .map_err(|_| FeedProblem::Unreachable)?;
        let io: Box<dyn Io> = self
            .tls
            .handshake(&host, what, tcp, self.rules.connect)
            .await
            .map_err(|_| {
                tracing::debug!(what, host = %host, "fetch: TLS failed");
                FeedProblem::Unreachable
            })?;
        let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(MAX_RESPONSE_HEAD.max(8192))
            .handshake::<_, Empty<Bytes>>(TokioIo::new(io))
            .await
            .map_err(|_| FeedProblem::Unreachable)?;
        let _driver = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let mut request = Request::get(if path.is_empty() { "/" } else { path })
            .header(header::HOST, authority)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, ask.accept)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CONNECTION, "close");
        if let Some(etag) = validators.etag.as_deref() {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(when) = validators.last_modified.as_deref() {
            request = request.header(header::IF_MODIFIED_SINCE, when);
        }
        let request = request
            .body(Empty::<Bytes>::new())
            .map_err(|_| FeedProblem::NotAllowed)?;
        let response = tokio::time::timeout(self.rules.head, sender.send_request(request))
            .await
            .map_err(|_| FeedProblem::TimedOut)?
            .map_err(|_| FeedProblem::Unreachable)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_MODIFIED => return Ok(Answer::NotModified),
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => {
                let next = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|location| url.join(location).ok())
                    .ok_or(FeedProblem::Unreachable)?;
                return Ok(Answer::Redirect(next));
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(FeedProblem::NotFound),
            status => {
                tracing::debug!(what, host = %host, status = status.as_u16(), "fetch: refused by the site");
                return Err(FeedProblem::Refused);
            }
        }
        let header_text = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.len() <= MAX_VALIDATOR_BYTES)
                .map(str::to_owned)
        };
        let found = Validators {
            etag: header_text(header::ETAG),
            last_modified: header_text(header::LAST_MODIFIED),
        };
        let bytes = self
            .read_body(response, ask.max_bytes)
            .await
            .inspect_err(|p| {
                tracing::debug!(what, host = %host, problem = p.as_str(), "fetch: the answer was not read");
            })?;
        Ok(Answer::Body(bytes, found))
    }

    /// The body of a `200` answer: at most `cap` bytes, counted while it
    /// streams in; a body that pauses or comes too slowly is
    /// [`FeedProblem::TimedOut`].
    async fn read_body(
        &self,
        response: hyper::Response<hyper::body::Incoming>,
        cap: usize,
    ) -> Result<Vec<u8>, FeedProblem> {
        let declared = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|n| n > u64::try_from(cap).unwrap_or(u64::MAX)) {
            return Err(FeedProblem::TooLarge);
        }
        let mut body = response.into_body();
        let mut data = Vec::new();
        let started = Instant::now();
        loop {
            let Ok(next) = tokio::time::timeout(self.rules.idle, body.frame()).await else {
                return Err(FeedProblem::TimedOut);
            };
            match next {
                None => return Ok(data),
                Some(Err(_)) => return Err(FeedProblem::Unreachable),
                Some(Ok(frame)) => {
                    let Some(chunk) = frame.data_ref() else {
                        continue;
                    };
                    if data.len().saturating_add(chunk.len()) > cap {
                        return Err(FeedProblem::TooLarge);
                    }
                    data.extend_from_slice(chunk);
                    if too_slow(data.len(), started.elapsed(), &self.rules) {
                        return Err(FeedProblem::TimedOut);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "calendar_feed_tests.rs"]
pub(crate) mod tests;
