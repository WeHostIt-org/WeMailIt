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
//! **A budget per site** ([`SiteBudget`]), so WeMailIt cannot be used to
//! hammer one site, however many people (or subscriptions) point at it:
//! every request (each redirect hop too) is counted against its host name
//! (without a trailing dot) and against the first [`ADDRESSES_TRIED`]
//! addresses it resolved to (the ones connected to, in canonical form),
//! across the whole engine (one engine per server process, one per desktop
//! app). The host is checked before its name is looked up and counted
//! after, together with its addresses, so a failed lookup spends nothing.
//! A host gets at most [`HOST_FETCHES_AT_ONCE`] requests at once and
//! [`HOST_FETCHES_PER_WINDOW`] in [`SITE_WINDOW`]; an address (which may
//! carry many sites on shared hosting or a CDN) [`ADDRESS_FETCHES_AT_ONCE`]
//! and [`ADDRESS_FETCHES_PER_WINDOW`]. One person takes at most
//! [`PERSON_SITE_SHARE`] of a site's window, so a site's budget is always
//! shared among at least ten people. A site that answers `429` or `503` is
//! left alone by that person for its `Retry-After` (at least
//! [`SITE_HOLD_MIN`], at most [`SITE_HOLD_MAX`], [`SITE_HOLD_DEFAULT`] when
//! it says nothing), and by everyone once it answered so
//! [`THROTTLED_PEOPLE_FOR_ALL`] different people in the window (one person's
//! answers alone never hold it for others). Over budget, nothing is asked of the site and the
//! fetch is busy. At most [`SITES_TRACKED`] sites are remembered; past it the
//! one used least recently that is neither running nor held is forgotten,
//! and one person adds at most [`PERSON_NEW_SITES`] new ones in a window.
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
//! the same rule without connecting to them. Such a lookup is counted in the
//! same budget per site, for the person asking, and honours the same holds.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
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

/// The window a site's requests are counted in.
pub const SITE_WINDOW: Duration = Duration::from_mins(10);
/// Requests to one host name at once, engine-wide. Two: a refresh is one
/// small `GET` (mostly answered `304`), so more at once only adds load.
pub const HOST_FETCHES_AT_ONCE: usize = 2;
/// Requests to one host name in [`SITE_WINDOW`], engine-wide: 120, one
/// every 5 seconds on average. Enough for about 4,300 subscriptions read
/// every 6 hours (17,000 read daily) on one host from one server, while a
/// site never sees more than 12 a minute from one WeMailIt.
pub const HOST_FETCHES_PER_WINDOW: usize = 120;
/// Requests to one address at once, engine-wide. Looser than a host's, as
/// one address may serve many sites (shared hosting, a CDN).
pub const ADDRESS_FETCHES_AT_ONCE: usize = 4;
/// Requests to one address in [`SITE_WINDOW`], engine-wide (twice a host's).
pub const ADDRESS_FETCHES_PER_WINDOW: usize = 240;
/// Requests one person makes to one host or address in [`SITE_WINDOW`]: a
/// tenth of a host's window, so ten people always have room. Above what a
/// person can start anyway in that time (10 by hand, 8 background reads).
pub const PERSON_SITE_SHARE: usize = 12;
/// Hosts and addresses tracked at once; past it, the entry used least
/// recently that is neither running nor held is dropped (its count starts
/// over), so memory stays bounded and nobody is locked out.
pub const SITES_TRACKED: usize = 4_096;
/// New hosts and addresses one person may add to the table in
/// [`SITE_WINDOW`] (security review F1: one person cannot fill it).
pub const PERSON_NEW_SITES: usize = 64;
/// Addresses of one lookup counted (and connected to): the first four, as
/// many as a connection tries.
pub const ADDRESSES_TRIED: usize = 4;
/// Different people a host answered `429` or `503` within [`SITE_WINDOW`]
/// before it is held for everyone; until then it is held for the people it
/// answered so only, however often it answered one of them (security review
/// F3, recheck N1).
pub const THROTTLED_PEOPLE_FOR_ALL: usize = 2;
/// How long a site is left alone after it answered `429` or `503` without a
/// usable `Retry-After`.
pub const SITE_HOLD_DEFAULT: Duration = Duration::from_mins(5);
/// The shortest such hold (a `Retry-After` of 0 still gives the site this).
pub const SITE_HOLD_MIN: Duration = Duration::from_mins(1);
/// The longest such hold, whatever the site asks: the subscription itself
/// waits longer ([`RETRY_AFTER_MAX`]); this only stops the whole engine.
pub const SITE_HOLD_MAX: Duration = Duration::from_mins(15);
/// The longest `Retry-After` honoured (a site asking for more is asked
/// again after this).
pub const RETRY_AFTER_MAX: Duration = Duration::from_hours(7 * 24);

/// The limits of a [`SiteBudget`] ([`SiteLimits::default`] in every engine;
/// tests make them smaller).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SiteLimits {
    pub window: Duration,
    pub host_at_once: usize,
    pub host_per_window: usize,
    pub address_at_once: usize,
    pub address_per_window: usize,
    pub person_share: usize,
    pub tracked: usize,
    pub person_new: usize,
}

impl Default for SiteLimits {
    fn default() -> Self {
        Self {
            window: SITE_WINDOW,
            host_at_once: HOST_FETCHES_AT_ONCE,
            host_per_window: HOST_FETCHES_PER_WINDOW,
            address_at_once: ADDRESS_FETCHES_AT_ONCE,
            address_per_window: ADDRESS_FETCHES_PER_WINDOW,
            person_share: PERSON_SITE_SHARE,
            tracked: SITES_TRACKED,
            person_new: PERSON_NEW_SITES,
        }
    }
}

/// A site as the budget counts it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum SiteKey {
    /// A host name, lower case (as the `url` crate gives it), without a
    /// trailing dot.
    Host(String),
    /// An address the host resolved to, in its canonical form (an
    /// IPv4-mapped IPv6 address is its IPv4 address).
    Address(IpAddr),
}

impl SiteKey {
    /// The key of host name `host`.
    pub(crate) fn host(host: &str) -> Self {
        Self::Host(host.strip_suffix('.').unwrap_or(host).to_owned())
    }

    /// The key of address `ip`.
    pub(crate) fn address(ip: IpAddr) -> Self {
        Self::Address(ip.to_canonical())
    }
}

/// What the budget knows of one site.
#[derive(Debug, Default)]
struct Site {
    /// Requests running now.
    running: usize,
    /// When each request of the window started, and for whom.
    started: VecDeque<(Instant, Arc<str>)>,
    /// Nobody asks it before this (it answered `429` or `503` to several).
    held_until: Option<Instant>,
    /// People it answered `429` or `503`, and until when it is held for
    /// each of them.
    held_for: Vec<(Arc<str>, Instant)>,
    /// When it answered `429` or `503` in the window, and to whom.
    throttled: VecDeque<(Instant, Arc<str>)>,
    /// When it was last used (its place in [`Table::order`]).
    used: Option<Instant>,
}

impl Site {
    fn forget_old(&mut self, now: Instant, window: Duration) {
        let old = |t: &Instant| now.saturating_duration_since(*t) >= window;
        while self.started.front().is_some_and(|(t, _)| old(t)) {
            self.started.pop_front();
        }
        while self.throttled.front().is_some_and(|(t, _)| old(t)) {
            self.throttled.pop_front();
        }
        if self.held_until.is_some_and(|h| h <= now) {
            self.held_until = None;
        }
        self.held_for.retain(|(_, until)| *until > now);
    }

    /// Whether it may be dropped from the table (its count then starts
    /// over): nothing running, and not held for anyone.
    fn evictable(&self) -> bool {
        self.running == 0 && self.held_until.is_none() && self.held_for.is_empty()
    }

    fn held_for(&self, who: &str) -> bool {
        self.held_until.is_some() || self.held_for.iter().any(|(w, _)| &**w == who)
    }
}

/// The table of a [`SiteBudget`].
#[derive(Debug, Default)]
struct Table {
    sites: HashMap<SiteKey, Site>,
    /// Sites by last use, oldest first (entries whose site was used again
    /// since are stale and skipped): what to drop when the table is full,
    /// without a scan of the whole table.
    order: VecDeque<(Instant, SiteKey)>,
    /// When each person added a new site in the window.
    added: HashMap<Arc<str>, VecDeque<Instant>>,
}

impl Table {
    /// Drops the least recently used site that may be dropped; `false`
    /// when none of the oldest few may. Never one of `keep` (the sites
    /// being taken).
    fn evict_one(&mut self, now: Instant, window: Duration, keep: &[SiteKey]) -> bool {
        // Bounded: a running or held site goes to the back, and at most
        // this many live sites are looked at. Stale entries (a site used
        // again since, or gone) are dropped without counting (security
        // recheck N2): each was paid for by the use that pushed it, and
        // they end with the queue.
        let mut looked = 0;
        while looked < 64 {
            let Some((at, key)) = self.order.pop_front() else {
                return false;
            };
            let Some(site) = self.sites.get_mut(&key) else {
                continue;
            };
            if site.used != Some(at) {
                continue;
            }
            looked += 1;
            site.forget_old(now, window);
            if site.evictable() && !keep.contains(&key) {
                self.sites.remove(&key);
                return true;
            }
            site.used = Some(now);
            self.order.push_back((now, key));
        }
        false
    }

    /// Marks `key` used at `now`.
    fn touch(&mut self, key: &SiteKey, now: Instant) {
        if let Some(site) = self.sites.get_mut(key) {
            site.used = Some(now);
            self.order.push_back((now, key.clone()));
        }
        // Stale entries are dropped now and then, so the queue stays near
        // the table's size.
        if self.order.len() > 4 * self.sites.len().max(64) {
            let sites = &self.sites;
            self.order
                .retain(|(at, k)| sites.get(k).is_some_and(|s| s.used == Some(*at)));
        }
    }
}

/// Requests per site, engine-wide (see the module docs). Never waits:
/// a site over its budget is busy at once, and nothing is asked of it.
#[derive(Debug, Default)]
pub(crate) struct SiteBudget {
    table: Mutex<Table>,
    limits: SiteLimits,
}

/// Requests taken from a [`SiteBudget`], given back (as running) when
/// dropped; they stay counted in their window.
#[derive(Debug)]
pub(crate) struct SitePass<'a> {
    budget: &'a SiteBudget,
    keys: Vec<SiteKey>,
}

impl Drop for SitePass<'_> {
    fn drop(&mut self) {
        let mut table = self.budget.lock();
        for key in &self.keys {
            if let Some(site) = table.sites.get_mut(key) {
                site.running = site.running.saturating_sub(1);
            }
        }
    }
}

impl SiteBudget {
    #[cfg(test)]
    pub(crate) fn with_limits(limits: SiteLimits) -> Self {
        Self {
            table: Mutex::default(),
            limits,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Table> {
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn caps(&self, key: &SiteKey) -> (usize, usize) {
        match key {
            SiteKey::Host(_) => (self.limits.host_at_once, self.limits.host_per_window),
            SiteKey::Address(_) => (self.limits.address_at_once, self.limits.address_per_window),
        }
    }

    /// Whether every site of `keys` has room for `who` now (nothing is
    /// counted: used before the lookup, so a site never asked spends
    /// nothing, code review F3).
    pub(crate) fn has_room(&self, keys: &[SiteKey], who: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.lock();
        keys.iter().all(|key| self.room(&mut guard, key, who, now))
    }

    fn room(&self, table: &mut Table, key: &SiteKey, who: &str, now: Instant) -> bool {
        let (at_once, per_window) = self.caps(key);
        let Some(site) = table.sites.get_mut(key) else {
            return true;
        };
        site.forget_old(now, self.limits.window);
        let mine = site.started.iter().filter(|(_, w)| &**w == who).count();
        !(site.held_for(who)
            || site.running >= at_once
            || site.started.len() >= per_window
            || mine >= self.limits.person_share)
    }

    /// Takes one request to every site of `keys` for `who`, or none of them
    /// (`None`: one is held, running its most, used up for its window, `who`
    /// used their share of it, or `who` added their most new sites to the
    /// table in the window).
    pub(crate) fn take(&self, keys: Vec<SiteKey>, who: &str) -> Option<SitePass<'_>> {
        let mut unique: Vec<SiteKey> = Vec::with_capacity(keys.len());
        for key in keys {
            if !unique.contains(&key) {
                unique.push(key);
            }
        }
        let keys = unique;
        let now = Instant::now();
        let window = self.limits.window;
        let mut guard = self.lock();
        let table = &mut *guard;
        if !keys.iter().all(|key| self.room(table, key, who, now)) {
            return None;
        }
        let new = keys
            .iter()
            .filter(|k| !table.sites.contains_key(*k))
            .count();
        let who: Arc<str> = Arc::from(who);
        if new > 0 {
            let added = table.added.entry(Arc::clone(&who)).or_default();
            while added
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= window)
            {
                added.pop_front();
            }
            if added.len() + new > self.limits.person_new {
                return None;
            }
            while table.sites.len() + new > self.limits.tracked {
                if !table.evict_one(now, window, &keys) {
                    return None;
                }
            }
            if table.added.len() > self.limits.tracked {
                table.added.retain(|_, times| {
                    times
                        .back()
                        .is_some_and(|t| now.saturating_duration_since(*t) < window)
                });
            }
            let added = table.added.entry(Arc::clone(&who)).or_default();
            added.extend(std::iter::repeat_n(now, new));
        }
        for key in &keys {
            let site = table.sites.entry(key.clone()).or_default();
            site.running += 1;
            site.started.push_back((now, Arc::clone(&who)));
            table.touch(key, now);
        }
        Some(SitePass { budget: self, keys })
    }

    /// `host` answered `who` with `429` or `503`: left alone by `who` for
    /// `hold` (bounded by [`SITE_HOLD_MIN`] and [`SITE_HOLD_MAX`]), and by
    /// everyone once it answered so [`THROTTLED_PEOPLE_FOR_ALL`] different
    /// people in the window.
    pub(crate) fn hold(&self, host: &SiteKey, who: &str, hold: Duration) {
        let hold = hold.clamp(SITE_HOLD_MIN, SITE_HOLD_MAX);
        let now = Instant::now();
        let window = self.limits.window;
        let mut guard = self.lock();
        let Some(site) = guard.sites.get_mut(host) else {
            return;
        };
        site.forget_old(now, window);
        let who: Arc<str> = Arc::from(who);
        let until = now + hold;
        site.throttled.push_back((now, Arc::clone(&who)));
        let mut people: Vec<&str> = site.throttled.iter().map(|(_, w)| &**w).collect();
        people.sort_unstable();
        people.dedup();
        // People, never answers: one person's answers alone, however many,
        // never hold the site for anyone else (security recheck N1).
        if people.len() >= THROTTLED_PEOPLE_FOR_ALL {
            site.held_until = Some(site.held_until.map_or(until, |h| h.max(until)));
        }
        match site.held_for.iter_mut().find(|(w, _)| *w == who) {
            Some((_, h)) => *h = (*h).max(until),
            None => site.held_for.push((who, until)),
        }
    }
}

/// Why a fetch gave no calendar ([`FeedFetcher::fetch_as`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FetchError {
    /// Refused before asking, or the site failed or refused.
    Problem(FeedProblem),
    /// The site answered `429` or `503`: try again no sooner than its
    /// `Retry-After` (at most [`RETRY_AFTER_MAX`]) when it gave one.
    Throttled(Option<Duration>),
    /// Over a site's budget ([`SiteBudget`]): the site was not asked.
    SiteBusy,
}

impl FetchError {
    /// What the person is told: a site asking to wait refused for now.
    pub(crate) fn problem(self) -> FeedProblem {
        match self {
            Self::Problem(p) => p,
            Self::Throttled(_) => FeedProblem::Refused,
            Self::SiteBusy => FeedProblem::Busy,
        }
    }
}

impl From<FeedProblem> for FetchError {
    fn from(p: FeedProblem) -> Self {
        Self::Problem(p)
    }
}

/// A `Retry-After` value: delay seconds or an HTTP date ([`http_date`]); at most
/// [`RETRY_AFTER_MAX`], never negative.
pub(crate) fn retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    let wait = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // More digits than fit is simply "a long time".
        Duration::from_secs(value.parse::<u64>().unwrap_or(u64::MAX))
    } else {
        let at = http_date(value)?;
        let secs = at
            .as_second()
            .saturating_sub(jiff::Timestamp::now().as_second());
        Duration::from_secs(u64::try_from(secs).unwrap_or(0))
    };
    Some(wait.min(RETRY_AFTER_MAX))
}

/// An HTTP date in any of its three forms (RFC 9110 section 5.6.7): the
/// usual one (`Sun, 06 Nov 1994 08:49:37 GMT`), the obsolete RFC 850 one
/// (`Sunday, 06-Nov-94 08:49:37 GMT`) and C's `asctime` one
/// (`Sun Nov  6 08:49:37 1994`), all in UTC.
fn http_date(value: &str) -> Option<jiff::Timestamp> {
    if let Ok(at) = jiff::fmt::rfc2822::DateTimeParser::new().parse_timestamp(value) {
        return Some(at);
    }
    let utc = |time: jiff::fmt::strtime::BrokenDownTime| {
        time.to_datetime()
            .ok()?
            .to_zoned(jiff::tz::TimeZone::UTC)
            .ok()
            .map(|z| z.timestamp())
    };
    if let Ok(time) = jiff::fmt::strtime::parse("%A, %d-%b-%y %H:%M:%S GMT", value) {
        return utc(time);
    }
    let spaced = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let time = jiff::fmt::strtime::parse("%a %b %d %H:%M:%S %Y", spaced).ok()?;
    utc(time)
}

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

#[derive(Debug)]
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
    sites: SiteBudget,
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
            sites: SiteBudget::default(),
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

    /// This fetcher with another budget per site (tests).
    #[cfg(test)]
    pub(crate) fn with_site_limits(mut self, limits: SiteLimits) -> Self {
        self.sites = SiteBudget::with_limits(limits);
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
    #[cfg(test)]
    pub(crate) async fn fetch(
        &self,
        url: &url::Url,
        validators: &Validators,
    ) -> Result<Fetched, FeedProblem> {
        self.fetch_as("test", url, validators)
            .await
            .map_err(FetchError::problem)
    }

    /// [`Self::fetch`] for `who` (the person's id, counted in each site's
    /// budget, [`SiteBudget`]), telling a site that asked to wait, or one
    /// over its budget, apart.
    pub(crate) async fn fetch_as(
        &self,
        who: &str,
        url: &url::Url,
        validators: &Validators,
    ) -> Result<Fetched, FetchError> {
        let ask = Ask {
            accept: ACCEPT,
            max_bytes: self.max_bytes,
            time_limit: self.time_limit,
            what: "calendar",
        };
        match self
            .fetch_with(who, url, validators, ask, &|_| true)
            .await?
        {
            Followed::Body(bytes, v, _) => Ok(Fetched::Body(bytes, v)),
            Followed::NotModified => Ok(Fetched::NotModified),
            // Every redirect is in scope for a calendar.
            Followed::LeftScope => Err(FeedProblem::NotAllowed.into()),
        }
    }

    /// Fetches `url` (checked by [`FeedFetcher::normalize`]) for `who` (the
    /// person's id, counted in each site's budget, [`SiteBudget`]) under
    /// every rule of the module docs, but with `ask`'s `Accept`, size and
    /// time (each at most this fetcher's own), never a version sent, and
    /// only redirects `scope` allows followed: the body of a `200` and the
    /// address that answered it, or why not (a site over its budget, or one
    /// that asked to wait, told apart).
    pub(crate) async fn fetch_document(
        &self,
        who: &str,
        url: &url::Url,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Document, FetchError> {
        let ask = Ask {
            max_bytes: ask.max_bytes.min(self.max_bytes),
            time_limit: ask.time_limit.min(self.time_limit),
            ..ask
        };
        match self
            .fetch_with(who, url, &Validators::default(), ask, scope)
            .await?
        {
            Followed::Body(bytes, _, at) => Ok(Document::Body(bytes, at)),
            // Nothing was sent, so nothing can be unchanged.
            Followed::NotModified => Err(FeedProblem::Refused.into()),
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
        who: &str,
        url: &url::Url,
        validators: &Validators,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Followed, FetchError> {
        let deadline = Instant::now() + ask.time_limit;
        tokio::time::timeout_at(
            deadline,
            self.follow(who, url.clone(), validators, ask, scope),
        )
        .await
        .unwrap_or_else(|_| {
            tracing::debug!(
                what = ask.what,
                host = url.host_str().unwrap_or(""),
                "fetch: no answer in time"
            );
            Err(FeedProblem::TimedOut.into())
        })
    }

    async fn follow(
        &self,
        who: &str,
        mut url: url::Url,
        validators: &Validators,
        ask: Ask,
        scope: RedirectScope<'_>,
    ) -> Result<Followed, FetchError> {
        // The last answer's version is the first site's: sent to it only,
        // never to another host a redirect leads to (security review I1).
        let first_host = url.host_str().map(str::to_owned);
        let none = Validators::default();
        for hop in 0..=MAX_REDIRECTS {
            let sent = if url.host_str() == first_host.as_deref() {
                validators
            } else {
                &none
            };
            // The budget is taken in `request`, once per hop.
            match self.request(who, &url, sent, ask).await? {
                Answer::Body(bytes, v) => return Ok(Followed::Body(bytes, v, url)),
                Answer::NotModified => return Ok(Followed::NotModified),
                Answer::Redirect(next) => {
                    if hop == MAX_REDIRECTS {
                        tracing::debug!(
                            what = ask.what,
                            host = url.host_str().unwrap_or(""),
                            "fetch: too many redirects"
                        );
                        return Err(FeedProblem::TooManyRedirects.into());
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
        Err(FeedProblem::TooManyRedirects.into())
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

    #[allow(clippy::too_many_lines)] // one request, from its checks to its body
    async fn request(
        &self,
        who: &str,
        url: &url::Url,
        validators: &Validators,
        ask: Ask,
    ) -> Result<Answer, FetchError> {
        let what = ask.what;
        if url.scheme() != "https" {
            tracing::debug!(
                what,
                host = url.host_str().unwrap_or(""),
                "fetch: not https"
            );
            return Err(FeedProblem::NotHttps.into());
        }
        let (host, port) = target(url).ok_or(FeedProblem::NotAllowed)?;
        if !self.port_allowed(port) {
            tracing::debug!(what, host = %host, port, "fetch: port refused");
            return Err(FeedProblem::NotAllowed.into());
        }
        // The site's budget, before anything is asked of it (not even its
        // name): the host is checked, not counted, so a lookup that fails
        // spends nothing; then the host and the addresses connected to are
        // taken together, or none of them.
        let host_key = SiteKey::host(&host);
        if !self.sites.has_room(std::slice::from_ref(&host_key), who) {
            tracing::debug!(what, host = %host, "fetch: the site's budget is used up");
            return Err(FetchError::SiteBusy);
        }
        let mut addrs = self.checked_addresses(&host, port).await?;
        addrs.truncate(ADDRESSES_TRIED);
        let mut keys = Vec::with_capacity(addrs.len() + 1);
        keys.push(host_key.clone());
        keys.extend(addrs.iter().map(|a| SiteKey::address(a.ip())));
        let Some(_pass) = self.sites.take(keys, who) else {
            tracing::debug!(what, host = %host, "fetch: the site's budget is used up");
            return Err(FetchError::SiteBusy);
        };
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
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(FeedProblem::NotFound.into()),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                let wait = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(retry_after);
                tracing::debug!(
                    what,
                    host = %host,
                    status = response.status().as_u16(),
                    "fetch: the site asked to wait"
                );
                // This person leaves the site alone for a while, and
                // everyone does once it asked several.
                self.sites
                    .hold(&host_key, who, wait.unwrap_or(SITE_HOLD_DEFAULT));
                return Err(FetchError::Throttled(wait));
            }
            status => {
                tracing::debug!(what, host = %host, status = status.as_u16(), "fetch: refused by the site");
                return Err(FeedProblem::Refused.into());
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
