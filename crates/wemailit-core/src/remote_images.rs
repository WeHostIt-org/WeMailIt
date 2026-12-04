//! Load Images: fetching the remote pictures of one message, for that message
//! only, when the person asks (`OwnerHandle::load_remote_images`).
//!
//! Remote images are blocked by default: the sanitiser removes every remote
//! picture address from the document and lists the fetchable ones
//! ([`crate::SafeHtml::remote_sources`]). When the person presses Load Images,
//! the engine (on the server, or the desktop app's own engine) fetches the
//! listed pictures itself and sanitises the message again with them
//! ([`crate::html::sanitize_with`]): each picture is judged exactly like an
//! inline part (PNG, JPEG, GIF or WebP by its bytes, never SVG, the pixel and
//! byte limits) and embedded as a `data:` URL. The frame document still loads
//! nothing (its policy stays `img-src data:`), and no remote address ever
//! reaches the window.
//!
//! # Not an open proxy
//!
//! Nothing here takes an address from a client: the only addresses fetched are
//! the ones the sanitiser listed from the stored message, at most
//! [`MAX_PICTURES`] distinct ones, and only for a message the owner's handle
//! may open (never one in Junk).
//!
//! # Every request
//!
//! 1. is `http` or `https` to port 80 or 443 ([`PICTURE_PORTS`]), with a
//!    plain host name or address and no user name or password in the URL;
//! 2. resolves the host **once** (within [`DNS_TIMEOUT`]) and refuses it when
//!    **any** address is not a public unicast address: loopback, private,
//!    link-local, shared (CGNAT), multicast, broadcast, unspecified,
//!    documentation and other reserved ranges, cloud metadata addresses and
//!    platform service networks (Azure's `168.63.129.16`, IBM Cloud's
//!    `161.26.0.0/16` and `166.8.0.0/14`), and the IPv6 forms that embed such
//!    an IPv4 address (IPv4-mapped, IPv4-compatible, NAT64, 6to4), as the
//!    mail engine's `server` connect policy classifies them, in the desktop
//!    app too; on the server also every address of the operator's
//!    [`PictureDenyList`] (`WEMAILIT_IMAGES_DENY`);
//! 3. connects to an address it checked, and checks that the peer is exactly
//!    that address (no second lookup, so DNS rebinding cannot change the
//!    target); `https` verifies the certificate and name against the platform
//!    trust store, as the mail connections do;
//! 4. sends `GET` with only `Host`, `User-Agent: WeMailIt`, an `Accept` of the
//!    four picture types, `Accept-Encoding: identity` and `Connection: close`:
//!    no cookie, no `Referer`, no `Authorization`, nothing that names the
//!    person, the message or the client's address;
//! 5. follows at most [`MAX_REDIRECTS`] redirects, each checked again from
//!    step 1, never from `https` to `http`;
//! 6. waits at most [`HEAD_TIMEOUT`] for the answer's head, then at most
//!    [`BODY_IDLE_TIMEOUT`] between two parts of the body, and gives up on a
//!    body slower than [`MIN_BODY_RATE`] (after [`BODY_RATE_GRACE`]), so a
//!    site that accepts and stalls frees its slot early;
//! 7. reads at most the engine's image byte limit for one picture, counted
//!    while the body streams in (a `Content-Length` over it stops it early,
//!    but is never trusted to be the size), and all pictures of the message
//!    together at most the engine's total image limit;
//! 8. keeps the bytes only when they are PNG, JPEG, GIF or WebP by their
//!    signature (the declared type is ignored).
//!
//! # Limits
//!
//! All pictures of a message are fetched within [`MESSAGE_TIME_LIMIT`],
//! [`PARALLEL_PER_MESSAGE`] at a time, with at most [`MESSAGE_REQUESTS`]
//! requests ([`MAX_PICTURES`] pictures and [`MESSAGE_REDIRECTS`] redirects in
//! total), and one owner's loads at most [`OWNER_REQUESTS_PER_MINUTE`]
//! requests a minute (on the server: per person). One load per owner
//! runs at a time and at most [`LOADS_AT_ONCE`] in the engine, which is
//! taken only once the blocked document is ready (never during the mail
//! server download). Engine-wide at most [`PARALLEL_ENGINE`] requests run
//! (every load's share, so one owner never makes another wait for it), and
//! per host at most [`HOST_PARALLEL`] at once and [`HOST_REQUESTS_PER_MINUTE`]
//! a minute, so many loads cannot flood one site. A picture that would wait
//! longer than [`SLOT_WAIT`] for a slot, or is over a budget, is held back
//! ([`PictureFailure::Limited`]) without asking any site.
//!
//! # Kept for a while
//!
//! The pictures and the document made with them are kept in memory per owner
//! and message for [`KEEP_FOR`] (never shared between owners), so that the
//! frame can show the document and Try Again fetches only the pictures that
//! failed. Nothing is written to disk. They are dropped at once when the
//! owner's mail changes under them (an account removed or pointed at another
//! server, messages gone in a sync) and, on the server, when the person signs
//! out.
//!
//! # Logs
//!
//! Failures are logged at debug level with the host only: never the path or
//! query of an address, never what the remote site answered.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::{header, Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::html::{raster_type, SafeHtml, MAX_REMOTE_PICTURES};
use crate::model::MessageId;
use crate::net::{classify, AddressClass, PictureDenyList, Resolver};
use crate::owner::OwnerId;
use crate::tls::{Io, TlsConfigCache};

/// Most distinct pictures fetched for one message.
pub const MAX_PICTURES: usize = MAX_REMOTE_PICTURES;
/// Time limit for all pictures of one message together.
pub const MESSAGE_TIME_LIMIT: Duration = Duration::from_secs(15);
/// Time limit of one connection attempt (and of a TLS handshake).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Time limit of one DNS lookup.
pub const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// Time limit for the answer's head (status line and headers), from the
/// request on.
pub const HEAD_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest pause between two parts of a picture's body.
pub const BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Slowest body accepted, in bytes per second on average since the head
/// arrived, once [`BODY_RATE_GRACE`] has passed.
pub const MIN_BODY_RATE: u64 = 16 * 1024;
/// How long a body may start slowly before [`MIN_BODY_RATE`] applies.
pub const BODY_RATE_GRACE: Duration = Duration::from_secs(3);
/// Most redirects followed for one picture.
pub const MAX_REDIRECTS: usize = 3;
/// Most redirects followed for all pictures of one message together.
pub const MESSAGE_REDIRECTS: u32 = 20;
/// Most requests for one message: one per picture, plus the redirects.
pub const MESSAGE_REQUESTS: u32 = 70;
/// The only ports pictures are fetched from.
pub const PICTURE_PORTS: [u16; 2] = [80, 443];
/// Pictures of one message fetched at once.
pub const PARALLEL_PER_MESSAGE: usize = 6;
/// Loads (messages) running at once, engine-wide.
pub const LOADS_AT_ONCE: usize = 8;
/// Pictures fetched at once, engine-wide: enough for every running load's
/// [`PARALLEL_PER_MESSAGE`], so one owner (one load at a time) holds at most
/// its own share and never makes another owner's load wait.
pub const PARALLEL_ENGINE: usize = LOADS_AT_ONCE * PARALLEL_PER_MESSAGE;
/// How long a load waits for one of [`LOADS_AT_ONCE`] before it is busy.
pub const LOAD_SLOT_WAIT: Duration = Duration::from_secs(2);
/// How long a picture waits for an engine-wide or a per-site slot before it
/// is held back ([`PictureFailure::Limited`]).
pub const SLOT_WAIT: Duration = Duration::from_secs(2);
/// Requests to one host running at once, engine-wide.
pub const HOST_PARALLEL: usize = 6;
/// Requests to one host per minute, engine-wide.
pub const HOST_REQUESTS_PER_MINUTE: u32 = 600;
/// The window of [`HOST_REQUESTS_PER_MINUTE`].
const HOST_WINDOW: Duration = Duration::from_secs(60);
/// Picture requests (pictures and redirects) one owner's loads may send per
/// minute, engine-wide: on the server, per person, on top of the server's
/// limit of loads per minute. Enough for about ten newsletters of 30
/// pictures a minute.
pub const OWNER_REQUESTS_PER_MINUTE: u32 = 300;
/// The window of [`OWNER_REQUESTS_PER_MINUTE`].
const OWNER_WINDOW: Duration = Duration::from_secs(60);
/// Owners tracked at once for [`OWNER_REQUESTS_PER_MINUTE`] (past it, the
/// entries whose minute has passed are dropped first).
const OWNERS_TRACKED: usize = 100_000;
/// Hosts tracked at once for the per-host limits; past it (all within their
/// minute or busy), requests to other hosts are held back.
const HOSTS_TRACKED: usize = 4096;

const _: () = assert!(PARALLEL_ENGINE >= LOADS_AT_ONCE * PARALLEL_PER_MESSAGE);
const _: () = assert!(MESSAGE_REQUESTS as usize == MAX_PICTURES + MESSAGE_REDIRECTS as usize);
/// How long the pictures and the document made with them are kept.
pub const KEEP_FOR: Duration = Duration::from_mins(10);
/// The `User-Agent` of every picture request: the same for everyone.
pub const USER_AGENT: &str = "WeMailIt";
/// The `Accept` of every picture request.
const ACCEPT: &str = "image/png,image/jpeg,image/gif,image/webp";
/// Most resolved addresses tried for one host.
const MAX_ADDRESSES: usize = 4;
/// Largest response head (status line and headers) read.
pub(crate) const MAX_RESPONSE_HEAD: usize = 16 * 1024;
/// Loads kept, engine-wide, and per owner.
const KEPT_LOADS: usize = 64;
const KEPT_LOADS_PER_OWNER: usize = 4;
/// Bytes of pictures and documents kept, engine-wide.
const KEPT_BYTES: usize = 128 * 1024 * 1024;

/// Why a picture could not be loaded. Never the remote site's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PictureFailure {
    /// The site answered that there is no such picture (404, 410).
    NotFound,
    /// What came back is not a PNG, JPEG, GIF or WebP picture (for example
    /// SVG).
    NotPicture,
    /// Larger than the image limits.
    TooLarge,
    /// The site did not answer in time.
    TimedOut,
    /// The site could not be reached, refused, or is not one WeMailIt fetches
    /// from (a private address, another port, too many redirects…).
    Unreachable,
    /// Held back by WeMailIt's own limits on fetching (requests per message,
    /// per person or per site, or every slot taken): nothing was asked of the
    /// site for it. Try Again later may load it.
    Limited,
}

impl PictureFailure {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::NotPicture => "not_picture",
            Self::TooLarge => "too_large",
            Self::TimedOut => "timed_out",
            Self::Unreachable => "unreachable",
            Self::Limited => "limited",
        }
    }
}

/// What Load Images did for one message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteImagesReport {
    /// Remote images in the message (each image, not each address).
    pub total: u32,
    /// Shown now.
    pub loaded: u32,
    /// Could not be loaded (`reasons` says why).
    pub failed: u32,
    /// Left out: past the first [`MAX_PICTURES`] addresses, never fetched.
    pub left_out: u32,
    /// Why images failed, each reason once, in a fixed order.
    pub reasons: Vec<PictureFailure>,
    /// Whether any remote site was asked (a name looked up or a request
    /// started) for this message, now or by an earlier load that is kept: the
    /// sender may then know the message was opened, even if nothing arrived.
    pub asked: bool,
}

/// Picture requests per owner (person) per minute, engine-wide
/// ([`OWNER_REQUESTS_PER_MINUTE`]): what one person's loads may send in a
/// minute, pictures and redirects together. Bounded ([`OWNERS_TRACKED`]);
/// an owner's entry goes once its minute has passed.
#[derive(Debug)]
pub(crate) struct OwnerBudget {
    per_minute: u32,
    windows: Mutex<HashMap<OwnerId, (Instant, u32)>>,
}

impl Default for OwnerBudget {
    fn default() -> Self {
        Self::new(OWNER_REQUESTS_PER_MINUTE)
    }
}

impl OwnerBudget {
    pub(crate) fn new(per_minute: u32) -> Self {
        Self {
            per_minute,
            windows: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<OwnerId, (Instant, u32)>> {
        self.windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Requests `owner` may still send in the current minute.
    pub(crate) fn left(&self, owner: &OwnerId) -> u32 {
        let now = Instant::now();
        self.lock()
            .get(owner)
            .filter(|(since, _)| now.saturating_duration_since(*since) < OWNER_WINDOW)
            .map_or(self.per_minute, |(_, used)| {
                self.per_minute.saturating_sub(*used)
            })
    }

    /// Counts `n` requests `owner` sent.
    pub(crate) fn spend(&self, owner: &OwnerId, n: u32) {
        if n == 0 {
            return;
        }
        let now = Instant::now();
        let mut windows = self.lock();
        if !windows.contains_key(owner) && windows.len() >= OWNERS_TRACKED {
            windows.retain(|_, (since, _)| now.saturating_duration_since(*since) < OWNER_WINDOW);
        }
        let entry = windows.entry(owner.clone()).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= OWNER_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(n);
    }
}

/// Requests one load may still send: one per picture, redirects from a
/// smaller shared allowance ([`MESSAGE_REDIRECTS`]), all within a total.
#[derive(Debug)]
pub(crate) struct RequestBudget {
    left: AtomicU32,
    redirects: AtomicU32,
    used: AtomicU32,
}

impl RequestBudget {
    pub(crate) fn new(requests: u32, redirects: u32) -> Self {
        Self {
            left: AtomicU32::new(requests),
            redirects: AtomicU32::new(redirects),
            used: AtomicU32::new(0),
        }
    }

    /// Takes one request (a redirect also from the redirect allowance),
    /// unless none is left.
    fn take(&self, redirect: bool) -> bool {
        let less = |n: u32| n.checked_sub(1);
        if redirect
            && self
                .redirects
                .try_update(Ordering::SeqCst, Ordering::SeqCst, less)
                .is_err()
        {
            return false;
        }
        if self
            .left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, less)
            .is_err()
        {
            if redirect {
                self.redirects.fetch_add(1, Ordering::SeqCst);
            }
            return false;
        }
        self.used.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// Requests taken so far.
    pub(crate) fn used(&self) -> u32 {
        self.used.load(Ordering::SeqCst)
    }
}

/// How the fetcher times and spreads its requests. [`Rules::default`] is what
/// every engine uses; tests make the times shorter and the limits smaller.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    pub dns: Duration,
    pub connect: Duration,
    pub head: Duration,
    pub idle: Duration,
    pub min_rate: u64,
    pub rate_grace: Duration,
    pub slot_wait: Duration,
    pub engine_parallel: usize,
    pub host_parallel: usize,
    pub host_per_minute: u32,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            dns: DNS_TIMEOUT,
            connect: CONNECT_TIMEOUT,
            head: HEAD_TIMEOUT,
            idle: BODY_IDLE_TIMEOUT,
            min_rate: MIN_BODY_RATE,
            rate_grace: BODY_RATE_GRACE,
            slot_wait: SLOT_WAIT,
            engine_parallel: PARALLEL_ENGINE,
            host_parallel: HOST_PARALLEL,
            host_per_minute: HOST_REQUESTS_PER_MINUTE,
        }
    }
}

/// Requests per host, engine-wide: how many run now and how many started in
/// the current minute. Bounded ([`HOSTS_TRACKED`]); a host's entry goes once
/// its minute has passed and nothing runs.
#[derive(Debug, Default)]
struct HostLimits(Mutex<HashMap<String, HostEntry>>);

#[derive(Debug)]
struct HostEntry {
    since: Instant,
    requests: u32,
    running: Arc<Semaphore>,
}

impl HostLimits {
    /// Counts one request to `host` and waits (at most `rules.slot_wait`) for
    /// one of its slots; [`PictureFailure::Limited`] when the host's minute
    /// is used up, its slots stay taken, or too many hosts are tracked.
    async fn take(
        &self,
        host: &str,
        rules: &Rules,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, PictureFailure> {
        let running = {
            let now = Instant::now();
            let mut map = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !map.contains_key(host) && map.len() >= HOSTS_TRACKED {
                map.retain(|_, e| {
                    now.saturating_duration_since(e.since) < HOST_WINDOW
                        || e.running.available_permits() < rules.host_parallel
                });
                if map.len() >= HOSTS_TRACKED {
                    return Err(PictureFailure::Limited);
                }
            }
            let entry = map.entry(host.to_owned()).or_insert_with(|| HostEntry {
                since: now,
                requests: 0,
                running: Arc::new(Semaphore::new(rules.host_parallel)),
            });
            if now.saturating_duration_since(entry.since) >= HOST_WINDOW {
                entry.since = now;
                entry.requests = 0;
            }
            if entry.requests >= rules.host_per_minute {
                return Err(PictureFailure::Limited);
            }
            entry.requests = entry.requests.saturating_add(1);
            Arc::clone(&entry.running)
        };
        tokio::time::timeout(rules.slot_wait, running.acquire_owned())
            .await
            .map_err(|_| PictureFailure::Limited)?
            .map_err(|_| PictureFailure::Limited)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().map_or(0, |m| m.len())
    }
}

/// Picture bytes the whole message may still use, shared by its requests.
#[derive(Debug)]
pub(crate) struct ByteBudget(AtomicUsize);

impl ByteBudget {
    pub(crate) fn new(bytes: usize) -> Self {
        Self(AtomicUsize::new(bytes))
    }

    /// Takes `n` bytes, unless fewer are left.
    pub(crate) fn take(&self, n: usize) -> bool {
        self.0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(n)
            })
            .is_ok()
    }

    /// Gives back `n` bytes of a picture that was not kept.
    pub(crate) fn give_back(&self, n: usize) {
        self.0.fetch_add(n, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn left(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Whether a picture may be fetched from `ip` on `port` in production: one of
/// [`PICTURE_PORTS`] and a public unicast address (see the module docs).
pub(crate) fn picture_address_allowed(ip: IpAddr, port: u16) -> bool {
    PICTURE_PORTS.contains(&port) && classify(ip.to_canonical()) == AddressClass::Public
}

/// The outcome of one request: the picture, or where it moved.
enum Answer {
    Picture(Vec<u8>),
    Redirect(url::Url),
}

/// Aborts the connection task when dropped.
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What [`Fetcher::fetch_all`] found: per address, the bytes or why not, in
/// the order asked; and whether any site was asked.
#[derive(Debug, Default)]
pub(crate) struct Fetched {
    pub results: Vec<(String, Result<Vec<u8>, PictureFailure>)>,
    pub asked: bool,
    /// Requests sent (pictures and redirects).
    pub requests: u32,
}

/// Fetches pictures under the rules of the module docs. One per engine.
#[derive(Debug)]
pub(crate) struct Fetcher {
    tls: TlsConfigCache,
    resolver: Resolver,
    /// Tests only (never set by configuration, and absent from release
    /// builds): loopback addresses on exactly this port are allowed, so a
    /// test can serve pictures from a local listener. Every other address
    /// and port stays refused.
    #[cfg(any(test, feature = "test-support"))]
    loopback_port: Option<u16>,
    /// The operator's refusals on top of the built-in ones (server only).
    deny: PictureDenyList,
    rules: Rules,
    /// Requests running engine-wide ([`PARALLEL_ENGINE`]).
    slots: Arc<Semaphore>,
    /// Requests per host, engine-wide.
    hosts: HostLimits,
}

impl Default for Fetcher {
    fn default() -> Self {
        let rules = Rules::default();
        Self {
            tls: TlsConfigCache::default(),
            resolver: Resolver::default(),
            #[cfg(any(test, feature = "test-support"))]
            loopback_port: None,
            deny: PictureDenyList::default(),
            rules,
            slots: Arc::new(Semaphore::new(rules.engine_parallel)),
            hosts: HostLimits::default(),
        }
    }
}

impl Fetcher {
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

    /// This fetcher with other times and limits (tests).
    #[cfg(test)]
    pub(crate) fn with_rules(mut self, rules: Rules) -> Self {
        self.rules = rules;
        self.slots = Arc::new(Semaphore::new(rules.engine_parallel));
        self
    }

    /// This fetcher, also refusing every address of `deny`.
    pub(crate) fn with_deny(mut self, deny: PictureDenyList) -> Self {
        self.deny = deny;
        self
    }

    /// The test listener's loopback address on its port (tests only).
    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn test_loopback(&self, ip: IpAddr, port: u16) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.loopback_port == Some(port) && ip.to_canonical().is_loopback()
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            let _ = (ip, port);
            false
        }
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn port_allowed(&self, port: u16) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.loopback_port == Some(port) {
            return true;
        }
        PICTURE_PORTS.contains(&port)
    }

    fn address_allowed(&self, ip: IpAddr, port: u16) -> bool {
        !self.deny.contains(ip)
            && (self.test_loopback(ip, port) || picture_address_allowed(ip, port))
    }

    /// Fetches `addresses` (at most [`MAX_PICTURES`]), each at most `cap`
    /// bytes, all together at most `total` bytes, with at most
    /// `max_requests` requests (and at most [`MESSAGE_REQUESTS`]), within
    /// [`MESSAGE_TIME_LIMIT`].
    pub(crate) async fn fetch_all(
        self: &Arc<Self>,
        addresses: Vec<String>,
        cap: usize,
        total: usize,
        max_requests: u32,
    ) -> Fetched {
        self.fetch_all_within(addresses, cap, total, max_requests, MESSAGE_TIME_LIMIT)
            .await
    }

    /// [`Fetcher::fetch_all`] within `limit` (tests use a shorter one).
    pub(crate) async fn fetch_all_within(
        self: &Arc<Self>,
        addresses: Vec<String>,
        cap: usize,
        total: usize,
        max_requests: u32,
        limit: Duration,
    ) -> Fetched {
        let deadline = Instant::now() + limit;
        let budget = Arc::new(ByteBudget::new(total));
        let requests = Arc::new(RequestBudget::new(
            max_requests.min(MESSAGE_REQUESTS),
            MESSAGE_REDIRECTS,
        ));
        let asked = Arc::new(AtomicBool::new(false));
        let per_message = Arc::new(Semaphore::new(PARALLEL_PER_MESSAGE));
        let mut set = tokio::task::JoinSet::new();
        for (i, address) in addresses.into_iter().take(MAX_PICTURES).enumerate() {
            let this = Arc::clone(self);
            let budget = Arc::clone(&budget);
            let requests = Arc::clone(&requests);
            let asked = Arc::clone(&asked);
            let per_message = Arc::clone(&per_message);
            set.spawn(async move {
                let result = tokio::time::timeout_at(deadline, async {
                    let _message = per_message
                        .acquire_owned()
                        .await
                        .map_err(|_| PictureFailure::Unreachable)?;
                    // Never waits long: a stalled load elsewhere cannot hold
                    // this one until its deadline.
                    let _engine = tokio::time::timeout(
                        this.rules.slot_wait,
                        this.slots.clone().acquire_owned(),
                    )
                    .await
                    .map_err(|_| PictureFailure::Limited)?
                    .map_err(|_| PictureFailure::Unreachable)?;
                    this.fetch(&address, cap, &budget, &requests, &asked).await
                })
                .await
                .unwrap_or(Err(PictureFailure::TimedOut));
                (i, address, result)
            });
        }
        let mut results = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(found) = joined {
                results.push(found);
            }
        }
        results.sort_by_key(|(i, _, _)| *i);
        Fetched {
            results: results.into_iter().map(|(_, a, r)| (a, r)).collect(),
            asked: asked.load(Ordering::SeqCst),
            requests: requests.used(),
        }
    }

    /// One picture, following at most [`MAX_REDIRECTS`] redirects (each also
    /// taken from the message's redirect allowance).
    pub(crate) async fn fetch(
        &self,
        address: &str,
        cap: usize,
        budget: &ByteBudget,
        requests: &RequestBudget,
        asked: &AtomicBool,
    ) -> Result<Vec<u8>, PictureFailure> {
        let mut url = url::Url::parse(address).map_err(|_| PictureFailure::Unreachable)?;
        for hop in 0..=MAX_REDIRECTS {
            match self
                .request(&url, cap, budget, requests, hop > 0, asked)
                .await?
            {
                Answer::Picture(bytes) => return Ok(bytes),
                Answer::Redirect(next) => {
                    if hop == MAX_REDIRECTS {
                        tracing::debug!(
                            host = url.host_str().unwrap_or(""),
                            "picture: too many redirects"
                        );
                        return Err(PictureFailure::Unreachable);
                    }
                    if !redirect_allowed(&url, &next) {
                        tracing::debug!(
                            host = url.host_str().unwrap_or(""),
                            "picture: redirect from https to http refused"
                        );
                        return Err(PictureFailure::Unreachable);
                    }
                    url = next;
                }
            }
        }
        Err(PictureFailure::Unreachable)
    }

    async fn request(
        &self,
        url: &url::Url,
        cap: usize,
        budget: &ByteBudget,
        requests: &RequestBudget,
        redirect: bool,
        asked: &AtomicBool,
    ) -> Result<Answer, PictureFailure> {
        let (host, port) = target(url).ok_or(PictureFailure::Unreachable)?;
        if !self.port_allowed(port) {
            tracing::debug!(host = %host, port, "picture: port refused");
            return Err(PictureFailure::Unreachable);
        }
        if !requests.take(redirect) {
            tracing::debug!(host = %host, "picture: the message's requests are used up");
            return Err(PictureFailure::Limited);
        }
        // Held for this request (this hop) only.
        let _host_slot = self.hosts.take(&host, &self.rules).await.inspect_err(|_| {
            tracing::debug!(host = %host, "picture: the site's limit is reached");
        })?;
        asked.store(true, Ordering::SeqCst);
        let mut addrs =
            match tokio::time::timeout(self.rules.dns, self.resolver.resolve(&host, port)).await {
                Err(_) => {
                    tracing::debug!(host = %host, "picture: lookup timed out");
                    return Err(PictureFailure::TimedOut);
                }
                Ok(found) => found.map_err(|_| PictureFailure::Unreachable)?,
            };
        let mut seen = std::collections::BTreeSet::new();
        addrs.retain(|a| seen.insert(*a));
        if addrs.is_empty() {
            return Err(PictureFailure::Unreachable);
        }
        // All or nothing: one refused address refuses the host.
        if addrs.iter().any(|a| !self.address_allowed(a.ip(), port)) {
            tracing::debug!(host = %host, "picture: address refused");
            return Err(PictureFailure::Unreachable);
        }
        let tcp = connect(&addrs, self.rules.connect).await?;
        let io: Box<dyn Io> = if url.scheme() == "https" {
            self.tls
                .handshake(&host, "picture", tcp, self.rules.connect)
                .await
                .map_err(|e| {
                    tracing::debug!(host = %host, timed_out = matches!(e, crate::Error::Timeout(_)), "picture: TLS failed");
                    PictureFailure::Unreachable
                })?
        } else {
            Box::new(tcp)
        };
        let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(MAX_RESPONSE_HEAD.max(8192))
            .handshake::<_, Empty<Bytes>>(TokioIo::new(io))
            .await
            .map_err(|_| PictureFailure::Unreachable)?;
        // Ends with this call on every path, including the caller's time
        // limit dropping this future.
        let _driver = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let request = Request::get(if path.is_empty() { "/" } else { path })
            .header(header::HOST, authority)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, ACCEPT)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(|_| PictureFailure::Unreachable)?;
        // A site that accepts and then says nothing frees the slot early.
        let response = tokio::time::timeout(self.rules.head, sender.send_request(request))
            .await
            .map_err(|_| {
                tracing::debug!(host = %host, "picture: no answer in time");
                PictureFailure::TimedOut
            })?
            .map_err(|_| PictureFailure::Unreachable)?;
        match response.status() {
            StatusCode::OK => {}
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
                    .ok_or(PictureFailure::Unreachable)?;
                return Ok(Answer::Redirect(next));
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(PictureFailure::NotFound),
            status => {
                tracing::debug!(host = %host, status = status.as_u16(), "picture: refused by the site");
                return Err(PictureFailure::Unreachable);
            }
        }
        read_picture(response, cap, budget, &self.rules)
            .await
            .inspect_err(|f| {
                if *f == PictureFailure::TimedOut {
                    tracing::debug!(host = %host, "picture: the body stalled or was too slow");
                }
            })
            .map(Answer::Picture)
    }
}

/// Whether a redirect from `from` to `to` may be followed: never from
/// `https` to anything else (the rest is checked like any address).
fn redirect_allowed(from: &url::Url, to: &url::Url) -> bool {
    from.scheme() != "https" || to.scheme() == "https"
}

/// Whether a body that has brought `bytes` in `elapsed` is slower than
/// `rules.min_rate` on average, once `rules.rate_grace` has passed.
pub(crate) fn too_slow(bytes: usize, elapsed: Duration, rules: &Rules) -> bool {
    let Some(counted) = elapsed.checked_sub(rules.rate_grace) else {
        return false;
    };
    let needed = u128::from(rules.min_rate).saturating_mul(counted.as_millis()) / 1000;
    u128::try_from(bytes).unwrap_or(u128::MAX) < needed
}

/// The body of a `200` answer: at most `cap` bytes and what `budget` has left,
/// counted while it streams in, and only a PNG, JPEG, GIF or WebP picture by
/// its bytes. A body that pauses longer than `rules.idle`, or comes slower
/// than `rules.min_rate`, is [`PictureFailure::TimedOut`].
async fn read_picture(
    response: hyper::Response<hyper::body::Incoming>,
    cap: usize,
    budget: &ByteBudget,
    rules: &Rules,
) -> Result<Vec<u8>, PictureFailure> {
    let declared = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > u64::try_from(cap).unwrap_or(u64::MAX)) {
        return Err(PictureFailure::TooLarge);
    }
    let mut body = response.into_body();
    let mut data = Vec::new();
    let started = Instant::now();
    let read = loop {
        let Ok(next) = tokio::time::timeout(rules.idle, body.frame()).await else {
            break Err(PictureFailure::TimedOut);
        };
        match next {
            None => break Ok(()),
            Some(Err(_)) => break Err(PictureFailure::Unreachable),
            Some(Ok(frame)) => {
                let Some(chunk) = frame.data_ref() else {
                    continue;
                };
                // Counted as it streams in, whatever the header said.
                if data.len().saturating_add(chunk.len()) > cap || !budget.take(chunk.len()) {
                    break Err(PictureFailure::TooLarge);
                }
                data.extend_from_slice(chunk);
                if too_slow(data.len(), started.elapsed(), rules) {
                    break Err(PictureFailure::TimedOut);
                }
            }
        }
    };
    if let Err(failure) = read {
        budget.give_back(data.len());
        return Err(failure);
    }
    if raster_type(&data).is_none() {
        budget.give_back(data.len());
        return Err(PictureFailure::NotPicture);
    }
    Ok(data)
}

/// The host (lower-case name or address, without brackets) and port of an
/// `http`/`https` URL without credentials and with a plain host.
pub(crate) fn target(url: &url::Url) -> Option<(String, u16)> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !crate::html::is_plain_link_host(url)
    {
        return None;
    }
    let host = match url.host()? {
        url::Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
        url::Host::Ipv4(a) => a.to_string(),
        url::Host::Ipv6(a) => a.to_string(),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, url.port_or_known_default()?))
}

/// Connects to the first checked address that answers, and checks that the
/// peer is exactly that address.
pub(crate) async fn connect(
    addrs: &[SocketAddr],
    limit: Duration,
) -> Result<TcpStream, PictureFailure> {
    for addr in addrs.iter().take(MAX_ADDRESSES) {
        match tokio::time::timeout(limit, TcpStream::connect(addr)).await {
            Ok(Ok(tcp)) => {
                if tcp.peer_addr().ok() != Some(*addr) {
                    return Err(PictureFailure::Unreachable);
                }
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Ok(Err(_)) => {}
            Err(_) => return Err(PictureFailure::TimedOut),
        }
    }
    Err(PictureFailure::Unreachable)
}

// ------------------------------------------------------------------- kept

/// One load kept for [`KEEP_FOR`]: the pictures fetched so far and the
/// document made with them.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub owner: OwnerId,
    pub message: MessageId,
    pub at: std::time::Instant,
    pub pictures: HashMap<String, Arc<Vec<u8>>>,
    pub asked: bool,
    pub document: Option<Arc<SafeHtml>>,
}

impl Kept {
    /// What the entry costs: the pictures, their addresses, and the document
    /// with its listed addresses.
    fn bytes(&self) -> usize {
        let pictures: usize = self
            .pictures
            .iter()
            .map(|(address, p)| address.len().saturating_add(p.len()))
            .sum();
        pictures.saturating_add(self.document.as_ref().map_or(0, |d| {
            d.html.len().saturating_add(crate::html::listed_bytes(d))
        }))
    }

    fn fresh(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.at) < KEEP_FOR
    }
}

/// The loads kept, per owner and message, oldest first. Never shared between
/// owners: every lookup names the owner.
#[derive(Debug, Default)]
pub(crate) struct KeptLoads {
    state: Mutex<KeptState>,
}

#[derive(Debug, Default)]
struct KeptState {
    entries: VecDeque<Kept>,
    /// Bumped by [`KeptLoads::forget_owner`]: a load that started before
    /// keeps nothing ([`KeptLoads::put`]).
    epoch: u64,
}

impl KeptLoads {
    fn lock(&self) -> std::sync::MutexGuard<'_, KeptState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Read before a load starts, for [`KeptLoads::put`].
    pub(crate) fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    /// Drops every load kept for `owner` (an account removed or pointed at
    /// another server, mail gone in a sync, the person signed out), and makes
    /// loads running now keep nothing.
    pub(crate) fn forget_owner(&self, owner: &OwnerId) {
        let mut state = self.lock();
        state.epoch = state.epoch.wrapping_add(1);
        state.entries.retain(|k| &k.owner != owner);
    }

    /// Takes the owner's kept load of `message`, if it is still fresh.
    pub(crate) fn take(&self, owner: &OwnerId, message: MessageId) -> Option<Kept> {
        let now = std::time::Instant::now();
        let mut state = self.lock();
        state.entries.retain(|k| k.fresh(now));
        let i = state
            .entries
            .iter()
            .position(|k| &k.owner == owner && k.message == message)?;
        state.entries.remove(i)
    }

    /// The document of the owner's kept load of `message`.
    pub(crate) fn document(&self, owner: &OwnerId, message: MessageId) -> Option<Arc<SafeHtml>> {
        let now = std::time::Instant::now();
        let state = self.lock();
        state
            .entries
            .iter()
            .find(|k| &k.owner == owner && k.message == message && k.fresh(now))
            .and_then(|k| k.document.clone())
    }

    /// The pictures of the owner's kept load of `message` (with a document:
    /// a load that showed something), for Show Large Pictures after Load
    /// Images.
    pub(crate) fn pictures(
        &self,
        owner: &OwnerId,
        message: MessageId,
    ) -> Option<HashMap<String, Arc<Vec<u8>>>> {
        let now = std::time::Instant::now();
        let state = self.lock();
        state
            .entries
            .iter()
            .find(|k| {
                &k.owner == owner && k.message == message && k.fresh(now) && k.document.is_some()
            })
            .map(|k| k.pictures.clone())
    }

    /// Keeps `kept` (replacing the owner's earlier one of the same message),
    /// dropping the oldest loads past the limits; nothing when an owner was
    /// forgotten since `epoch` was read ([`KeptLoads::epoch`]).
    pub(crate) fn put(&self, kept: Kept, epoch: u64) {
        let size = kept.bytes();
        if size > KEPT_BYTES {
            return;
        }
        let now = std::time::Instant::now();
        let mut state = self.lock();
        if state.epoch != epoch {
            return;
        }
        let entries = &mut state.entries;
        entries.retain(|k| k.fresh(now) && !(k.owner == kept.owner && k.message == kept.message));
        while entries.iter().filter(|k| k.owner == kept.owner).count() >= KEPT_LOADS_PER_OWNER {
            let Some(i) = entries.iter().position(|k| k.owner == kept.owner) else {
                break;
            };
            entries.remove(i);
        }
        while entries.len() >= KEPT_LOADS
            || entries
                .iter()
                .map(Kept::bytes)
                .sum::<usize>()
                .saturating_add(size)
                > KEPT_BYTES
        {
            if entries.pop_front().is_none() {
                break;
            }
        }
        entries.push_back(kept);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().entries.len()
    }
}

/// One load of an owner running; released when dropped ([`LoadClaims`]).
pub(crate) struct LoadClaim {
    claims: Arc<Mutex<std::collections::HashSet<OwnerId>>>,
    owner: OwnerId,
}

impl Drop for LoadClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.owner);
    }
}

/// The owners with a load running: one each.
#[derive(Debug, Default)]
pub(crate) struct LoadClaims(Arc<Mutex<std::collections::HashSet<OwnerId>>>);

impl LoadClaims {
    /// Claims the owner's one load, unless it is running already.
    pub(crate) fn claim(&self, owner: &OwnerId) -> Option<LoadClaim> {
        let mut set = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set.insert(owner.clone()).then(|| LoadClaim {
            claims: Arc::clone(&self.0),
            owner: owner.clone(),
        })
    }
}

/// The report of a load from the blocked document's list, the failures by
/// address, and the document made with the pictures (`None`: it could not be
/// made, so nothing is shown).
pub(crate) fn report(
    blocked: &SafeHtml,
    failures: &HashMap<String, PictureFailure>,
    loaded: Option<&SafeHtml>,
    asked: bool,
) -> RemoteImagesReport {
    let total = blocked
        .remote_images_blocked
        .saturating_add(blocked.remote_images_loaded);
    let shown = loaded.map_or(0, |l| l.remote_images_loaded);
    let left_out = blocked.remote_images_over_limit.min(total);
    let failed = total.saturating_sub(shown).saturating_sub(left_out);
    let mut reasons = std::collections::BTreeSet::new();
    if failed > 0 {
        let mut explained: u32 = 0;
        let mut fetched: u32 = 0;
        for source in &blocked.remote_sources {
            match failures.get(&source.address) {
                Some(reason) => {
                    reasons.insert(*reason);
                    explained = explained.saturating_add(source.images);
                }
                None => fetched = fetched.saturating_add(source.images),
            }
        }
        // Fetched, but refused when judged (pixels, the message's total) or
        // the document with them could not be made.
        if fetched > shown {
            reasons.insert(PictureFailure::TooLarge);
        }
        // Remote images that are not fetchable at all (another scheme, a
        // user name in the address…).
        let listed = explained.saturating_add(fetched);
        if total.saturating_sub(left_out) > listed {
            reasons.insert(PictureFailure::Unreachable);
        }
    }
    RemoteImagesReport {
        total,
        loaded: shown,
        failed,
        left_out,
        reasons: reasons.into_iter().collect(),
        asked,
    }
}

#[cfg(test)]
#[path = "remote_images_tests.rs"]
mod tests;
