//! Calendars subscribed by address (calendar-next.html, view 5, decisions
//! 12 to 14; the rules are in [`crate::calendar::subscribe`] and the
//! fetcher in [`crate::calendar_feed`]).
//!
//! - **Ids first**: the account and the calendar are looked up within the
//!   owner and the accounts the scope sees; a foreign id is "not found".
//! - **Fetched by WeMailIt**: by this engine (the server for the web client,
//!   the app for the desktop), never by the mail server, one fetch per
//!   person at a time and [`crate::calendar_feed::FETCHES_AT_ONCE`] in all.
//!   The engine's fetch slot is given back as soon as the answer is in:
//!   reading it is held by [`READS_AT_ONCE`] instead (security review L4).
//! - **Fetches a person asks for are limited** (security review M4):
//!   subscribing and Refresh Now together at most [`PERSON_FETCHES`] in
//!   [`PERSON_FETCH_WINDOW`], counted before anything is fetched (refused
//!   attempts too), and one subscription is refreshed by hand at most once
//!   in [`MANUAL_REFRESH_GAP_SECS`]. Both answer `busy`, and nothing is
//!   asked of the site.
//! - **Reading a file is bounded**: [`crate::calendar::file`] stops at its
//!   limits and deadline, and at most [`READS_AT_ONCE`] files are read at
//!   once in the engine (the permit is held by the read itself, so a request
//!   that gives up does not free it early); a person reads one file for an
//!   import at a time.
//! - **Nothing is lost**: a fetch that fails, an answer that cannot be read,
//!   or an empty calendar where there were events changes nothing stored;
//!   removing keeps the calendar with its events under Recently Deleted.
//! - **A budget per site**, engine-wide and fair between people
//!   ([`crate::calendar_feed::SiteBudget`]): a site over it is not asked,
//!   the subscription waits 5 to 15 minutes (not a failure), and the
//!   background pass goes on with the person's other sites.
//! - **No room to keep every event** is a read that worked, with a note:
//!   what fits is stored with the new `ETag`, and the subscription is due
//!   again after its own refresh.
//! - **A fault while reading** (a calendar that stops the reader) counts as
//!   a failure, so it backs off; a subscription whose events could not be
//!   stored is undone, never left empty.
//! - **A failing subscription backs off**: the wait after a failure starts
//!   at [`RETRY_FIRST_SECS`] (the shortest refresh, so a failing site is
//!   never asked more often than a working one) and doubles with each
//!   failure in a row, up to [`RETRY_MAX_SECS`], lengthened at random by up
//!   to [`RETRY_JITTER_PERCENT`]; a clean read (or `304`) starts it again.
//!   A site that answers `429` or `503` with `Retry-After` is not asked
//!   before then (at most [`crate::calendar_feed::RETRY_AFTER_MAX`]), by the
//!   background pass or Refresh Now; without `Retry-After`, not by Refresh
//!   Now within [`crate::calendar_feed::SITE_HOLD_DEFAULT`]. Conditional requests (`ETag`,
//!   `Last-Modified`) keep an unchanged calendar from being sent again.
//! - **The calendar's own zone** (`X-WR-TIMEZONE`, an IANA zone): times its
//!   events write without a zone are placed in it
//!   ([`crate::calendar::edit::with_calendar_zone`]), as the publisher
//!   meant, instead of floating in the viewer's zone.
//! - **Never logged, never stored in the clear**: the address (it may hold
//!   a private key) is sealed (AES-256-GCM) with a key of the account kept
//!   beside its mail password ([`SecretKind::CalendarFeedKey`]), so on each
//!   back end it has the protection the mail password has (security review
//!   L2); its host is stored apart for the lists, and logged at debug level
//!   by the fetcher only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use super::calendar_write::blocking;
use super::contacts::unix_now;
use super::{Inner, Scope};
use crate::calendar::file::{self, CalendarFile};
use crate::calendar::subscribe::{
    address_host, subscription_name, FeedProblem, Refresh, RefreshOutcome, RemovedSubscription,
    SubscribeOutcome, SubscriptionsRefreshed, MAX_NAME_CHARS, MAX_SUBSCRIPTIONS_PER_ACCOUNT,
};
use crate::calendar::Calendar;
use crate::calendar_feed::{FetchError, Fetched, Validators, SITE_HOLD_DEFAULT, SITE_HOLD_MIN};
use crate::dav::{host_key, DavKind};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;
use crate::secret::{Secret, SecretKind};
use crate::store::{
    CreateRefused, FetchRecord, ItemIndex, NewItem, NewSubscription, SubscriptionRow, SyncEnd,
    SyncState,
};

/// Most subscriptions refreshed by one background pass of a person (the
/// rest wait for the next pass).
pub const DUE_PER_PASS: usize = 4;
/// Most fetches one person starts (subscribing and Refresh Now together)
/// within [`PERSON_FETCH_WINDOW`].
pub const PERSON_FETCHES: usize = 10;
/// The window [`PERSON_FETCHES`] is counted in.
pub const PERSON_FETCH_WINDOW: Duration = Duration::from_mins(10);
/// Shortest time between two refreshes of one subscription asked for by
/// hand (seconds), counted from its last fetch of any kind.
pub const MANUAL_REFRESH_GAP_SECS: i64 = 60;
/// Calendar files read at once in the engine (subscriptions and imports).
pub const READS_AT_ONCE: usize = 2;
/// How long a read waits for one of [`READS_AT_ONCE`] before it is busy.
pub const READ_WAIT: Duration = Duration::from_secs(10);
/// The wait after a first failed refresh (seconds): the shortest refresh
/// there is, so a failing site is never asked more often than a working one.
pub const RETRY_FIRST_SECS: i64 = 6 * 3_600;
/// The longest wait between two tries of a failing subscription (seconds):
/// the longest refresh, a week. Reached after six failures in a row (6, 12,
/// 24, 48, 96 hours, then a week).
pub const RETRY_MAX_SECS: i64 = 7 * 86_400;
/// Each wait after a failure is lengthened at random by up to this percent,
/// so subscriptions that failed together (a site down for a while) are not
/// all tried again at the same moment.
pub const RETRY_JITTER_PERCENT: i64 = 10;
/// How soon a subscription that was fetched but could not be read for lack
/// of a free read ([`READS_AT_ONCE`]) is tried again (seconds): neither a
/// failure nor a read, and not fetched again at every pass (recheck N3).
pub const READ_BUSY_WAIT_SECS: i64 = 15 * 60;
/// How long a subscription whose site was over its budget waits at most
/// before it is tried again (seconds): [`SITE_BUSY_WAIT_MIN_SECS`] to this,
/// at random. Not a failure (code review F1).
pub const SITE_BUSY_WAIT_SECS: i64 = 15 * 60;
/// See [`SITE_BUSY_WAIT_SECS`].
pub const SITE_BUSY_WAIT_MIN_SECS: i64 = 5 * 60;
/// A subscription postponed by its site's budget while its last good read
/// is more than this many of its own refresh periods old shows `busy` as its
/// problem (still not a failure; security recheck N4). Three: one or two
/// missed reads are a busy hour on a shared host; three in a row mean its
/// events are older than the person chose to allow (18 hours at the most
/// frequent refresh, 3 days daily, 3 weeks weekly).
pub const POSTPONED_SILENT_PERIODS: i64 = 3;

/// The wait after the site's budget refused (seconds), from 16 random
/// bits: [`SITE_BUSY_WAIT_MIN_SECS`] to [`SITE_BUSY_WAIT_SECS`].
fn site_busy_wait(jitter: u16) -> i64 {
    SITE_BUSY_WAIT_MIN_SECS
        + (SITE_BUSY_WAIT_SECS - SITE_BUSY_WAIT_MIN_SECS) * i64::from(jitter) / 65_535
}

/// The wait (seconds) before the next try of a subscription that has now
/// failed `failures` times in a row: [`RETRY_FIRST_SECS`] doubled for each
/// failure before this one, at most [`RETRY_MAX_SECS`], lengthened by
/// `jitter` (0 to 65,535 for 0 to [`RETRY_JITTER_PERCENT`]); never sooner
/// than the site's `Retry-After`.
pub(crate) fn retry_wait(failures: u32, retry_after: Option<Duration>, jitter: u16) -> i64 {
    let doublings = failures.saturating_sub(1).min(20);
    let base = RETRY_FIRST_SECS
        .saturating_mul(1_i64 << doublings)
        .min(RETRY_MAX_SECS);
    let base = base + base * RETRY_JITTER_PERCENT * i64::from(jitter) / (100 * 65_536);
    let asked = retry_after.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    base.max(asked)
}

/// The account has as many subscriptions as it may.
const TOO_MANY: &str = "This account already has 20 subscribed calendars (removed ones under \
                        Recently Deleted count too). Remove one before adding another";
/// A person already has a file being read for an import.
const READING_ALREADY: &str = "A calendar file is being read already. Try again in a moment";
/// Too many files are being read at once.
const READING_BUSY: &str = "Many calendars are being read at once. Try again in a moment";
/// The prefix of a sealed address (its format's version).
const SEALED_PREFIX: &str = "v1.";

fn calendar_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "calendar",
        id: id.0,
    }
}

/// The engine's limits on fetching and reading calendar files
/// ([`Inner::feed_limits`]).
#[derive(Debug)]
pub(crate) struct FeedLimits {
    /// Files read at once ([`READS_AT_ONCE`]).
    reads: Arc<Semaphore>,
    /// Owners with a file being read for an import.
    import_turns: Mutex<HashSet<OwnerId>>,
    /// Owners with a file being read (one of [`READS_AT_ONCE`] each).
    read_turns: Mutex<HashSet<OwnerId>>,
    /// When each owner started the fetches of the last
    /// [`PERSON_FETCH_WINDOW`].
    asked: Mutex<HashMap<OwnerId, VecDeque<Instant>>>,
    /// Held while an account's feed key is made, so two subscriptions made
    /// at once never seal with two different keys.
    key_lock: tokio::sync::Mutex<()>,
    /// [`PERSON_FETCHES`] (other only in tests).
    person_fetches: AtomicUsize,
    /// [`MANUAL_REFRESH_GAP_SECS`] (other only in tests).
    manual_gap_secs: AtomicI64,
}

impl Default for FeedLimits {
    fn default() -> Self {
        Self {
            reads: Arc::new(Semaphore::new(READS_AT_ONCE)),
            import_turns: Mutex::new(HashSet::new()),
            read_turns: Mutex::new(HashSet::new()),
            asked: Mutex::new(HashMap::new()),
            key_lock: tokio::sync::Mutex::new(()),
            person_fetches: AtomicUsize::new(PERSON_FETCHES),
            manual_gap_secs: AtomicI64::new(MANUAL_REFRESH_GAP_SECS),
        }
    }
}

impl FeedLimits {
    /// Other limits on the fetches a person asks for (tests, which ask
    /// for more, faster, than a person would).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_budget(&self, person_fetches: usize, manual_gap_secs: i64) {
        self.person_fetches.store(person_fetches, Ordering::Relaxed);
        self.manual_gap_secs
            .store(manual_gap_secs, Ordering::Relaxed);
    }

    /// Whether a refresh by hand last tried at `last` (Unix seconds) is
    /// too soon now.
    fn too_soon(&self, last: Option<i64>) -> bool {
        let gap = self.manual_gap_secs.load(Ordering::Relaxed);
        last.is_some_and(|t| unix_now() - t < gap)
    }

    /// Counts one fetch `owner` asks for; `false` (nothing counted) when
    /// they have asked for [`PERSON_FETCHES`] in the last
    /// [`PERSON_FETCH_WINDOW`].
    fn count_asked(&self, owner: &OwnerId) -> bool {
        let most = self.person_fetches.load(Ordering::Relaxed);
        let Ok(mut all) = self.asked.lock() else {
            return false;
        };
        let now = Instant::now();
        all.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.duration_since(*t) >= PERSON_FETCH_WINDOW)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        let mine = all.entry(owner.clone()).or_default();
        if mine.len() >= most {
            return false;
        }
        mine.push_back(now);
        true
    }
}

/// A person's turn in a set of [`Inner`] (one fetch, or one import read, at
/// a time), given back when dropped.
pub(super) struct Turn {
    inner: Arc<Inner>,
    owner: OwnerId,
    set: fn(&Inner) -> &Mutex<HashSet<OwnerId>>,
}

impl Turn {
    pub(super) fn take(
        inner: &Arc<Inner>,
        owner: &OwnerId,
        set: fn(&Inner) -> &Mutex<HashSet<OwnerId>>,
    ) -> Option<Self> {
        let mut turns = set(inner).lock().ok()?;
        turns.insert(owner.clone()).then(|| Self {
            inner: Arc::clone(inner),
            owner: owner.clone(),
            set,
        })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Ok(mut turns) = (self.set)(&self.inner).lock() {
            turns.remove(&self.owner);
        }
    }
}

fn feed_turns(inner: &Inner) -> &Mutex<HashSet<OwnerId>> {
    &inner.feed_turns
}

fn import_turns(inner: &Inner) -> &Mutex<HashSet<OwnerId>> {
    &inner.feed_limits.import_turns
}

fn read_turns(inner: &Inner) -> &Mutex<HashSet<OwnerId>> {
    &inner.feed_limits.read_turns
}

/// 32 hex digits of the SHA-256 of `uid`.
pub(super) fn uid_digest(uid: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, uid.as_bytes());
    let mut out = String::with_capacity(32);
    for b in digest.as_ref().iter().take(16) {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02x}"));
    }
    out
}

/// The events of `file` ready to store (for `index_feed`); `None`
/// when indexing took longer than a read may.
fn index_items(file: CalendarFile) -> Option<Vec<FeedItem>> {
    let deadline = Instant::now() + file::READ_TIME_LIMIT;
    let zone = file.zone;
    // The items' total stays within the file's limit after the rewrite too
    // (security review F8).
    let mut total: usize = file.items.iter().map(|i| i.raw.len()).sum();
    let mut out = Vec::with_capacity(file.items.len());
    for item in file.items {
        if Instant::now() > deadline {
            return None;
        }
        let key = item_key(&item.uid);
        // Times written without a zone are in the calendar's own, when it
        // names one (an item that would grow too large, or the whole past
        // its limit, keeps them as written).
        let grown = zone
            .as_deref()
            .and_then(|z| crate::calendar::edit::with_calendar_zone(&item.raw, z))
            .filter(|raw| raw.len() <= file::MAX_ITEM_BYTES)
            .map(|raw| (total - item.raw.len() + raw.len(), raw))
            .filter(|(sum, _)| *sum <= file::MAX_TOTAL_ITEM_BYTES);
        let raw = match grown {
            Some((sum, raw)) => {
                total = sum;
                raw
            }
            None => item.raw,
        };
        let index = ItemIndex::of(DavKind::Calendar, &raw);
        out.push((key, raw, index));
    }
    Some(out)
}

/// The stored key (and made-up path) of an event identity of a feed: a
/// digest of its `UID`, so the same event keeps its place at each refresh.
fn item_key(uid: &str) -> String {
    format!("{}.ics", uid_digest(uid))
}

/// A name the person typed, as kept (one plain line, `None` when empty).
fn asked_name(name: Option<&str>) -> Option<String> {
    name.map(|n| {
        crate::contacts::vcard::clean_line(n, MAX_NAME_CHARS)
            .trim()
            .to_owned()
    })
    .filter(|n| !n.is_empty())
}

/// The data a sealed address of `account` is bound to.
fn seal_aad(account: AccountId) -> String {
    format!("wemailit-calendar-feed/account/{}", account.0)
}

fn sealing_key(key: &[u8; 32]) -> Result<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key)
        .map(LessSafeKey::new)
        .map_err(|_| Error::Internal("the calendar feed key could not be used".into()))
}

/// `address` sealed with `key` for `account`: `v1.` and the base64 of a
/// random nonce and the ciphertext.
fn seal_address(key: &[u8; 32], account: AccountId, address: &str) -> Result<String> {
    let mut nonce = [0u8; NONCE_LEN];
    crate::tls::random_bytes(&mut nonce)?;
    let mut data = address.as_bytes().to_vec();
    sealing_key(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(seal_aad(account).as_bytes()),
            &mut data,
        )
        .map_err(|_| Error::Internal("a calendar address could not be sealed".into()))?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&data);
    Ok(format!(
        "{SEALED_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(out)
    ))
}

/// The address `sealed` holds, if `key` opens it for `account`.
fn open_address(key: &[u8; 32], account: AccountId, sealed: &str) -> Option<String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(sealed.strip_prefix(SEALED_PREFIX)?)
        .ok()?;
    if raw.len() < NONCE_LEN {
        return None;
    }
    let (nonce, data) = raw.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut data = data.to_vec();
    let plain = sealing_key(key)
        .ok()?
        .open_in_place(nonce, Aad::from(seal_aad(account).as_bytes()), &mut data)
        .ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

/// One event identity of a feed, ready to store: its key, its text and its
/// index ([`Scope::index_feed`]).
type FeedItem = (String, Vec<u8>, ItemIndex);

/// How a fetch and read of an address ended.
enum Read {
    File(CalendarFile, Validators),
    Unchanged,
}

/// Why a fetch and read gave nothing to store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fail {
    /// Held back by WeMailIt's own limits (the person's turn, the engine's
    /// fetch slots) before the site was asked: nothing is recorded.
    Busy,
    /// Held back by the site's budget before it was asked: not a failure;
    /// due again in [`SITE_BUSY_WAIT_SECS`] at the latest, so the person's
    /// other sites are reached first (code review F1).
    SiteBusy,
    /// Fetched and stored what fits, with a note for the person (no room to
    /// keep every event): recorded as a refresh that worked (code review
    /// F4).
    Noted(FeedProblem),
    /// Fetched, but no read was free: tried again after
    /// [`READ_BUSY_WAIT_SECS`].
    ReadBusy,
    /// Failed (refused before asking, the site failed or refused, or the
    /// answer could not be used), with the site's `Retry-After` if it gave
    /// one: recorded, and the subscription backs off.
    Problem(FeedProblem, Option<Duration>),
}

impl Fail {
    /// What the person is told.
    fn problem(self) -> FeedProblem {
        match self {
            Self::Busy | Self::SiteBusy | Self::ReadBusy => FeedProblem::Busy,
            Self::Noted(p) | Self::Problem(p, _) => p,
        }
    }
}

/// 16 random bits, for the jitter of [`retry_wait`].
fn jitter() -> Result<u16> {
    let mut bytes = [0u8; 2];
    crate::tls::random_bytes(&mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

impl Scope {
    /// Runs `f` (reading a calendar file) on the blocking pool once one of
    /// the engine's [`READS_AT_ONCE`] is free (waiting at most
    /// [`READ_WAIT`]); `None` when none came free, or when this person
    /// already has a file being read (one of the engine's reads each, so
    /// one person never holds them all: security recheck N3). The permit
    /// and the turn go with the read, so they are held until the read
    /// really ends.
    pub(super) async fn read_file<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<Option<T>> {
        let Some(turn) = Turn::take(&self.engine.inner, &self.owner, read_turns) else {
            return Ok(None);
        };
        let reads = Arc::clone(&self.inner().feed_limits.reads);
        let Ok(Ok(permit)) = tokio::time::timeout(READ_WAIT, reads.acquire_owned()).await else {
            return Ok(None);
        };
        blocking(move || {
            let _held = (permit, turn);
            f()
        })
        .await
        .map(Some)
    }

    /// Reads a file for an import ([`file::read_for_import`]): one per
    /// person at a time, within the engine's reads.
    pub(super) async fn read_import_file(
        &self,
        raw: Vec<u8>,
    ) -> Result<std::result::Result<(CalendarFile, Vec<file::ItemFacts>), file::FileProblem>> {
        let Some(turn) = Turn::take(&self.engine.inner, &self.owner, import_turns) else {
            return Err(Error::Busy(READING_ALREADY.into()));
        };
        let read = self
            .read_file(move || {
                let _turn = turn;
                file::read_for_import(&raw)
            })
            .await?;
        read.ok_or_else(|| Error::Busy(READING_BUSY.into()))
    }

    /// The account's calendar feed key, made (and kept beside its mail
    /// password) when `make` and it has none yet.
    async fn feed_key(
        &self,
        account: AccountId,
        make: bool,
    ) -> Result<Option<Zeroizing<[u8; 32]>>> {
        let _held = self.inner().feed_limits.key_lock.lock().await;
        if let Some(secret) = self
            .secret_get(account, SecretKind::CalendarFeedKey)
            .await?
        {
            let raw = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .decode(secret.expose())
                    .unwrap_or_default(),
            );
            return Ok(<[u8; 32]>::try_from(raw.as_slice())
                .ok()
                .map(Zeroizing::new));
        }
        if !make {
            return Ok(None);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        crate::tls::random_bytes(&mut key[..])?;
        let text = base64::engine::general_purpose::STANDARD.encode(&key[..]);
        self.secret_set(account, SecretKind::CalendarFeedKey, Secret::new(text))
            .await?;
        Ok(Some(key))
    }

    /// The address of subscription `row`, or `None` when it can no longer
    /// be opened (its key is gone).
    async fn address_of(&self, row: &SubscriptionRow) -> Result<Option<String>> {
        Ok(self
            .feed_key(row.account, false)
            .await?
            .and_then(|key| open_address(&key, row.account, &row.sealed_address)))
    }

    /// One fetch of `url` for this person: their turn, a slot of the
    /// engine's for the fetch only, then the reading of the answer as a
    /// calendar file (within the engine's reads).
    async fn read_feed(
        &self,
        url: &url::Url,
        validators: &Validators,
    ) -> Result<std::result::Result<Read, Fail>> {
        let Some(_turn) = Turn::take(&self.engine.inner, &self.owner, feed_turns) else {
            return Ok(Err(Fail::Busy));
        };
        let feeds = self.feeds();
        let Ok(slot) = feeds.slot().await else {
            return Ok(Err(Fail::Busy));
        };
        let fetched = feeds.fetch_as(self.owner.as_str(), url, validators).await;
        // The engine's fetch slot is free again before the reading.
        drop(slot);
        let (bytes, got) = match fetched {
            Ok(Fetched::Body(bytes, got)) => (bytes, got),
            Ok(Fetched::NotModified) => return Ok(Ok(Read::Unchanged)),
            Err(FetchError::SiteBusy) => return Ok(Err(Fail::SiteBusy)),
            // Not asked again by hand before the site's `Retry-After`, nor
            // before the hold it gets when it gave none (security review
            // F3: Refresh Now cannot ask it again at once).
            Err(e @ FetchError::Throttled(wait)) => {
                let wait = wait.map_or(SITE_HOLD_DEFAULT, |w| w.max(SITE_HOLD_MIN));
                return Ok(Err(Fail::Problem(e.problem(), Some(wait))));
            }
            Err(FetchError::Problem(p)) => return Ok(Err(Fail::Problem(p, None))),
        };
        // A fault while reading the answer is the answer's doing: caught
        // here and told as not a calendar, so only a local fault is left to
        // reach `refresh_row` as an error (recheck N5).
        let Some(read) = self
            .read_file(move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| file::split(&bytes))).ok()
            })
            .await?
        else {
            return Ok(Err(Fail::ReadBusy));
        };
        Ok(match read {
            Some(Ok(file)) => Ok(Read::File(file, got)),
            Some(Err(p)) => Err(Fail::Problem(FeedProblem::of_file(p), None)),
            None => Err(Fail::Problem(FeedProblem::NotCalendar, None)),
        })
    }

    /// The events of `file` ready to store: each with its stored key, its
    /// text (times without a zone placed in the calendar's own) and its
    /// index. `Err(Fail::ReadBusy)` when no read was free; a problem when
    /// it took too long.
    async fn index_feed(
        &self,
        file: CalendarFile,
    ) -> Result<std::result::Result<Vec<FeedItem>, Fail>> {
        // Indexing is reading too: within its own deadline (recheck N3). A
        // fault while indexing is the calendar's doing, as in `read_feed`
        // (recheck N5).
        let Some(indexed) = self
            .read_file(move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || index_items(file)))
            })
            .await?
        else {
            return Ok(Err(Fail::ReadBusy));
        };
        Ok(match indexed {
            Ok(Some(items)) => Ok(items),
            Ok(None) => Err(Fail::Problem(
                FeedProblem::of_file(file::FileProblem::TooComplex),
                None,
            )),
            Err(_) => Err(Fail::Problem(FeedProblem::NotCalendar, None)),
        })
    }

    /// Puts `items` in subscription `id` (account `account`, filed under
    /// `host`) as the site has them now: each identity stored or replaced,
    /// those the site no longer has removed. Nothing is removed when a
    /// storage limit left something out. Returns the problem, if any (what
    /// fits is stored).
    async fn store_feed(
        &self,
        account: AccountId,
        id: DavCollectionId,
        host: &str,
        items: Vec<FeedItem>,
    ) -> Result<Option<FeedProblem>> {
        let caps = self.dav_caps();
        let owner = self.owner.clone();
        let host = host.to_owned();
        self.db()
            .call(move |s| {
                let Some(generation) = s.begin_dav_full_sync(&owner, account, id, &host)? else {
                    return Ok(Some(FeedProblem::NotFound));
                };
                let new: Vec<NewItem<'_>> = items
                    .iter()
                    .map(|(key, raw, index)| NewItem {
                        href: key,
                        key,
                        etag: None,
                        raw,
                        index,
                    })
                    .collect();
                let Some(stored) = s.store_dav_items(&owner, account, id, &host, &new, caps)?
                else {
                    return Ok(Some(FeedProblem::NotFound));
                };
                let seen: Vec<String> = items.iter().map(|(k, _, _)| k.clone()).collect();
                let full = stored.limit.is_none();
                s.end_dav_round(
                    &owner,
                    account,
                    id,
                    &host,
                    &SyncEnd {
                        removed: &[],
                        seen: &seen,
                        full_gen: Some(generation),
                        state: if full {
                            SyncState::Complete {
                                token: None,
                                ctag: None,
                            }
                        } else {
                            SyncState::Keep
                        },
                    },
                )?;
                Ok((!full).then_some(FeedProblem::TooLargeToKeep))
            })
            .await
    }

    /// Calendar `id` of account `account` on `host`, as the list shows it.
    async fn listed_calendar(
        &self,
        account: AccountId,
        host: String,
        id: DavCollectionId,
    ) -> Result<Calendar> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.calendars(&owner, account, &host))
            .await?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| calendar_not_found(id))
    }

    /// Subscription `id` of this person on an account the scope sees.
    async fn subscription_row(&self, id: DavCollectionId) -> Result<SubscriptionRow> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.subscription(&owner, &visible, id))
            .await?
            .ok_or_else(|| calendar_not_found(id))
    }

    /// [`OwnerHandle::subscribe_calendar`](crate::OwnerHandle::subscribe_calendar).
    #[allow(clippy::too_many_lines)] // one subscription, from its checks to its first read
    pub(crate) async fn subscribe_calendar(
        &self,
        account: AccountId,
        address: String,
        name: Option<String>,
        refresh: Refresh,
    ) -> Result<SubscribeOutcome> {
        let host = host_key(&self.account(account).await?.config.imap.host);
        // Counted before anything else: a refused attempt counts too.
        if !self.inner().feed_limits.count_asked(&self.owner) {
            return Ok(SubscribeOutcome::Refused(FeedProblem::Busy));
        }
        let url = match self.feeds().normalize(&address) {
            Ok(url) => url,
            Err(p) => return Ok(SubscribeOutcome::Refused(p)),
        };
        let owner = self.owner.clone();
        let at = unix_now();
        let count = self
            .db()
            .read(move |s| s.subscription_count(&owner, account, at))
            .await?;
        if count >= MAX_SUBSCRIPTIONS_PER_ACCOUNT {
            return Err(Error::Refused(TOO_MANY.into()));
        }
        let (file, got) = match self.read_feed(&url, &Validators::default()).await? {
            Ok(Read::File(file, got)) => (file, got),
            // Nothing was sent, so nothing can be unchanged.
            Ok(Read::Unchanged) => return Ok(SubscribeOutcome::Refused(FeedProblem::NotCalendar)),
            Err(fail) => {
                let p = fail.problem();
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    outcome = p.as_str(),
                    "calendar subscription refused"
                );
                return Ok(SubscribeOutcome::Refused(p));
            }
        };
        let feed_host = address_host(&url);
        let name = subscription_name(
            asked_name(name.as_deref()).as_deref(),
            file.name.as_deref(),
            &feed_host,
        );
        // Indexed before the subscription is made, so an answer that cannot
        // be indexed leaves nothing behind (security review F2).
        let left_out = file.left_out;
        let items = match self.index_feed(file).await? {
            Ok(items) => items,
            Err(fail) => {
                let p = fail.problem();
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    outcome = p.as_str(),
                    "calendar subscription refused"
                );
                return Ok(SubscribeOutcome::Refused(p));
            }
        };
        let Some(key) = self.feed_key(account, true).await? else {
            return Err(Error::Internal("no calendar feed key was made".into()));
        };
        let sealed = seal_address(&key, account, url.as_str())?;
        let token = crate::contacts::edit::new_uid()?;
        let owner = self.owner.clone();
        let (h, n, t, fh) = (host.clone(), name, token, feed_host);
        let made = self
            .db()
            .call(move |s| {
                s.create_subscription(
                    &owner,
                    &NewSubscription {
                        account,
                        host: &h,
                        name: &n,
                        address: &sealed,
                        feed_host: &fh,
                        refresh,
                        token: &t,
                    },
                )
            })
            .await?;
        let id = match made {
            Ok(id) => id,
            Err(CreateRefused::TooMany) => return Err(Error::Refused(TOO_MANY.into())),
            Err(CreateRefused::AccountGone) => {
                return Err(Error::NotFound {
                    what: "account",
                    id: account.0,
                })
            }
        };
        let note = match self.store_feed(account, id, &host, items).await {
            Ok(note) => note,
            Err(e) => {
                // Never an empty subscription left behind (security review
                // F2): the one just made is undone.
                let owner = self.owner.clone();
                if self
                    .db()
                    .call(move |s| s.undo_new_subscription(&owner, id))
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        owner = %self.owner,
                        calendar = id.0,
                        "a subscription that could not be stored was not undone"
                    );
                }
                return Err(e);
            }
        };
        self.record(id, &got, left_out, note).await?;
        tracing::info!(
            owner = %self.owner,
            account = %account,
            calendar = id.0,
            "calendar subscribed"
        );
        Ok(SubscribeOutcome::Subscribed(
            self.listed_calendar(account, host, id).await?,
        ))
    }

    /// Records a read that was stored: its validators, the events left out,
    /// and the note for the person when not every event could be kept (a
    /// read that worked all the same: code review F4).
    async fn record(
        &self,
        id: DavCollectionId,
        got: &Validators,
        left_out: u32,
        note: Option<FeedProblem>,
    ) -> Result<()> {
        let got = got.clone();
        let owner = self.owner.clone();
        self.db()
            .call(move |s| {
                s.record_subscription_fetch(
                    &owner,
                    id,
                    &FetchRecord::Fetched {
                        etag: got.etag.as_deref(),
                        last_modified: got.last_modified.as_deref(),
                        left_out,
                        note,
                    },
                )
            })
            .await
    }

    /// Records how a refresh of `row` that stored nothing new ended
    /// (`fail`): nothing when WeMailIt's own limits held it back; a short
    /// random wait when the site's budget did, so other sites are reached
    /// (not a failure); a short wait when the answer could not be read yet;
    /// else one more failure in a row, and the wait grows ([`retry_wait`]).
    async fn record_fail(&self, row: &SubscriptionRow, fail: Fail) -> Result<()> {
        let record = match fail {
            // A read with a note was recorded as a read already.
            Fail::Busy | Fail::Noted(_) => return Ok(()),
            Fail::SiteBusy => FetchRecord::Postponed {
                wait_secs: site_busy_wait(jitter()?),
                busy_after_periods: POSTPONED_SILENT_PERIODS,
            },
            Fail::ReadBusy => FetchRecord::Deferred {
                wait_secs: READ_BUSY_WAIT_SECS,
            },
            Fail::Problem(problem, retry_after) => FetchRecord::Failed {
                problem,
                wait_secs: retry_wait(row.failures.saturating_add(1), retry_after, jitter()?),
                not_before: retry_after.map(|d| {
                    unix_now().saturating_add(i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
                }),
            },
        };
        let (id, owner) = (row.id, self.owner.clone());
        self.db()
            .call(move |s| s.record_subscription_fetch(&owner, id, &record))
            .await
    }

    /// Fetches subscription `row` again; why it gave nothing, if it did
    /// (what was stored stays).
    async fn refresh_row(&self, row: &SubscriptionRow) -> Result<Option<Fail>> {
        let fail = match self.refresh_row_once(row).await {
            Ok(fail) => fail,
            // Whatever went wrong here is a local fault (the store busy, an
            // internal error; a fault while reading the answer was told as
            // not a calendar already). Recorded as a failure, so the
            // subscription backs off instead of being fetched again at every
            // pass (security review F2), with the busy status: WeMailIt held
            // it back, the calendar is not blamed (recheck N5).
            Err(e) => {
                let fail = Fail::Problem(FeedProblem::Busy, None);
                if self.record_fail(row, fail).await.is_err() {
                    tracing::warn!(
                        owner = %self.owner,
                        calendar = row.id.0,
                        "a failed calendar subscription refresh could not be recorded"
                    );
                }
                tracing::info!(
                    owner = %self.owner,
                    account = %row.account,
                    calendar = row.id.0,
                    outcome = "error",
                    "calendar subscription refresh"
                );
                return match e {
                    // An internal fault: told as busy.
                    Error::Internal(_) => Ok(Some(fail)),
                    e => Err(e),
                };
            }
        };
        if let Some(fail) = fail {
            self.record_fail(row, fail).await?;
        }
        tracing::info!(
            owner = %self.owner,
            account = %row.account,
            calendar = row.id.0,
            outcome = fail.map_or("refreshed", |f| f.problem().as_str()),
            "calendar subscription refresh"
        );
        Ok(fail)
    }

    /// [`Self::refresh_row`] up to recording a failure.
    async fn refresh_row_once(&self, row: &SubscriptionRow) -> Result<Option<Fail>> {
        let Some(address) = self.address_of(row).await? else {
            return Ok(Some(Fail::Problem(FeedProblem::AddressLost, None)));
        };
        let url = match self.feeds().normalize(&address) {
            Ok(url) => url,
            Err(p) => return Ok(Some(Fail::Problem(p, None))),
        };
        let sent = Validators {
            etag: row.etag.clone(),
            last_modified: row.last_modified.clone(),
        };
        Ok(match self.read_feed(&url, &sent).await? {
            Ok(Read::Unchanged) => {
                // As before: the same validators, the same events.
                let (id, owner) = (row.id, self.owner.clone());
                self.db()
                    .call(move |s| s.record_subscription_fetch(&owner, id, &FetchRecord::Unchanged))
                    .await?;
                None
            }
            Ok(Read::File(file, got)) => {
                if file.items.is_empty() && row.items > 0 {
                    // Never taken as the site removing everything: an empty
                    // calendar keeps what was read (`emptied`), and one whose
                    // every event was too large to keep is not emptied.
                    Some(Fail::Problem(
                        if file.events == 0 {
                            FeedProblem::Emptied
                        } else {
                            FeedProblem::TooLargeToKeep
                        },
                        None,
                    ))
                } else {
                    let left_out = file.left_out;
                    match self.index_feed(file).await? {
                        Err(fail) => Some(fail),
                        Ok(items) => {
                            match self
                                .store_feed(row.account, row.id, &row.host, items)
                                .await?
                            {
                                None => {
                                    self.record(row.id, &got, left_out, None).await?;
                                    None
                                }
                                // What fits is stored: a read that worked,
                                // with a note (code review F4).
                                Some(p @ FeedProblem::TooLargeToKeep) => {
                                    self.record(row.id, &got, left_out, Some(p)).await?;
                                    Some(Fail::Noted(p))
                                }
                                Some(p) => Some(Fail::Problem(p, None)),
                            }
                        }
                    }
                }
            }
            Err(fail) => Some(fail),
        })
    }

    /// [`OwnerHandle::refresh_calendar_subscription`](crate::OwnerHandle::refresh_calendar_subscription).
    pub(crate) async fn refresh_calendar_subscription(
        &self,
        id: DavCollectionId,
    ) -> Result<RefreshOutcome> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        // By hand: not again within a minute of the last fetch, and within
        // the person's own budget (counted before anything is fetched).
        // Nor before the site's own `Retry-After`: what it answered last is
        // still the answer (nothing is asked, nothing counted).
        // Nor a row never read yet: its Subscribe call is still storing (or
        // undoing) the first read, and a refresh must not run beside it.
        let limits = &self.inner().feed_limits;
        let problem = if row.last_attempt_at.is_none() || limits.too_soon(row.last_attempt_at) {
            Some(FeedProblem::Busy)
        } else if row.not_before.is_some_and(|t| t > unix_now()) {
            Some(row.problem.unwrap_or(FeedProblem::Refused))
        } else if !limits.count_asked(&self.owner) {
            Some(FeedProblem::Busy)
        } else {
            self.refresh_row(&row).await?.map(Fail::problem)
        };
        Ok(RefreshOutcome {
            calendar: self.listed_calendar(row.account, row.host, id).await?,
            problem,
        })
    }

    /// [`OwnerHandle::update_calendar_subscription`](crate::OwnerHandle::update_calendar_subscription).
    pub(crate) async fn update_calendar_subscription(
        &self,
        id: DavCollectionId,
        name: Option<String>,
        refresh: Option<Refresh>,
    ) -> Result<Calendar> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        let name = match name {
            Some(n) => Some(asked_name(Some(&n)).ok_or_else(|| {
                Error::invalid_config("name", "a subscribed calendar needs a name")
            })?),
            None => None,
        };
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.update_subscription(&owner, id, name.as_deref(), refresh))
            .await?;
        self.listed_calendar(row.account, row.host, id).await
    }

    /// [`OwnerHandle::remove_calendar_subscription`](crate::OwnerHandle::remove_calendar_subscription).
    pub(crate) async fn remove_calendar_subscription(&self, id: DavCollectionId) -> Result<()> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.remove_subscription(&owner, id))
            .await?;
        tracing::info!(
            owner = %self.owner,
            account = %row.account,
            calendar = id.0,
            "calendar subscription removed (kept under Recently Deleted)"
        );
        Ok(())
    }

    /// [`OwnerHandle::restore_calendar_subscription`](crate::OwnerHandle::restore_calendar_subscription).
    pub(crate) async fn restore_calendar_subscription(
        &self,
        id: DavCollectionId,
    ) -> Result<Calendar> {
        let row = self.subscription_row(id).await?;
        if !row.removed {
            return Err(calendar_not_found(id));
        }
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.restore_subscription(&owner, id))
            .await?;
        self.listed_calendar(row.account, row.host, id).await
    }

    /// [`OwnerHandle::removed_calendar_subscriptions`](crate::OwnerHandle::removed_calendar_subscriptions).
    pub(crate) async fn removed_calendar_subscriptions(&self) -> Result<Vec<RemovedSubscription>> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .read(move |s| s.removed_subscriptions(&owner, &visible, now))
            .await
    }

    /// [`OwnerHandle::refresh_due_subscriptions`](crate::OwnerHandle::refresh_due_subscriptions):
    /// this person's background pass. It first forgets their subscriptions
    /// whose time under Recently Deleted ran out
    /// ([`crate::store::Store::forget_expired_removed_subscriptions`], the
    /// one place that happens), then refreshes those due.
    pub(crate) async fn refresh_due_subscriptions(&self) -> Result<SubscriptionsRefreshed> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.forget_expired_removed_subscriptions(&owner, now))
            .await?;
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        let due = self
            .db()
            .read(move |s| s.due_subscriptions(&owner, &visible, now, DUE_PER_PASS))
            .await?;
        let mut done = SubscriptionsRefreshed::default();
        let mut seen: HashSet<DavCollectionId> = HashSet::new();
        for id in due {
            if !seen.insert(id) {
                continue;
            }
            let Ok(row) = self.subscription_row(id).await else {
                continue;
            };
            match self.refresh_row(&row).await {
                Ok(None | Some(Fail::Noted(_))) => done.refreshed += 1,
                // WeMailIt's own limits: the rest waits for the next pass.
                Ok(Some(Fail::Busy | Fail::ReadBusy)) => break,
                // That site's budget only: it waits a few minutes, and
                // others may go.
                Ok(Some(Fail::SiteBusy)) => {}
                Ok(Some(Fail::Problem(..))) | Err(_) => done.failed += 1,
            }
        }
        Ok(done)
    }

    /// Other limits on the fetches a person asks for (tests).
    #[cfg(test)]
    pub(crate) fn set_feed_budget_for_tests(&self, fetches: usize, gap_secs: i64) {
        self.inner().feed_limits.set_budget(fetches, gap_secs);
    }

    /// Makes removed subscription `id` removed `days` days ago (tests).
    #[cfg(test)]
    pub(crate) async fn age_removed_subscription_for_tests(
        &self,
        id: DavCollectionId,
        days: i64,
    ) -> Result<()> {
        self.db()
            .call(move |s| s.age_removed_subscription(id, days))
            .await
    }

    /// Makes subscription `id` due now (tests).
    #[cfg(test)]
    pub(crate) async fn make_subscription_due_for_tests(&self, id: DavCollectionId) -> Result<()> {
        self.db().call(move |s| s.make_subscription_due(id)).await
    }

    /// When subscription `id` is next due (seconds from now), its failures
    /// in a row, and when the site said to ask again (from now) (tests).
    #[cfg(test)]
    pub(crate) async fn subscription_schedule_for_tests(
        &self,
        id: DavCollectionId,
    ) -> Result<(i64, u32, Option<i64>)> {
        self.db().read(move |s| s.subscription_schedule(id)).await
    }

    /// The validators stored for subscription `id` (tests).
    #[cfg(test)]
    pub(crate) async fn subscription_validators_for_tests(
        &self,
        id: DavCollectionId,
    ) -> Result<(Option<String>, Option<String>)> {
        self.db().read(move |s| s.subscription_validators(id)).await
    }

    /// Moves the last good read of subscription `id` `secs` into the past
    /// (tests).
    #[cfg(test)]
    pub(crate) async fn age_subscription_read_for_tests(
        &self,
        id: DavCollectionId,
        secs: i64,
    ) -> Result<()> {
        self.db()
            .call(move |s| s.age_subscription_read(id, secs))
            .await
    }

    /// The address of subscription `id` as stored (tests).
    #[cfg(test)]
    pub(crate) async fn stored_subscription_address_for_tests(
        &self,
        id: DavCollectionId,
    ) -> Result<String> {
        self.db()
            .read(move |s| s.stored_subscription_address(id))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_keeps_its_stored_key() {
        assert_eq!(item_key("a@b"), item_key("a@b"));
        assert_ne!(item_key("a@b"), item_key("a@c"));
        assert_eq!(item_key("x").get(32..), Some(".ics"));
        assert_eq!(item_key("x").len(), 36);
        assert_eq!(uid_digest("x").len(), 32);
    }

    #[test]
    fn a_typed_name_is_one_plain_line() {
        assert_eq!(asked_name(Some("  ")), None);
        assert_eq!(asked_name(None), None);
        assert_eq!(
            asked_name(Some(" UK\nHolidays ")).as_deref(),
            Some("UK Holidays")
        );
    }

    #[test]
    fn an_address_is_sealed_for_its_account_only() {
        let key = [7u8; 32];
        let address = "https://cal.example.org/private/abc123secret/basic.ics";
        let sealed = seal_address(&key, AccountId(3), address).unwrap();
        assert!(sealed.starts_with(SEALED_PREFIX));
        assert!(!sealed.contains("abc123secret"));
        assert_ne!(sealed, seal_address(&key, AccountId(3), address).unwrap());
        assert_eq!(
            open_address(&key, AccountId(3), &sealed).as_deref(),
            Some(address)
        );
        // Another account, another key, or a changed byte: not opened.
        assert_eq!(open_address(&key, AccountId(4), &sealed), None);
        assert_eq!(open_address(&[8u8; 32], AccountId(3), &sealed), None);
        let mut bent = sealed.clone();
        bent.pop();
        bent.push(if sealed.ends_with('A') { 'B' } else { 'A' });
        assert_eq!(open_address(&key, AccountId(3), &bent), None);
        assert_eq!(open_address(&key, AccountId(3), address), None);
    }

    #[test]
    fn the_wait_after_failures_doubles_to_a_week_and_honours_the_site() {
        let hour = 3_600;
        assert_eq!(retry_wait(0, None, 0), 6 * hour);
        assert_eq!(retry_wait(1, None, 0), 6 * hour);
        assert_eq!(retry_wait(2, None, 0), 12 * hour);
        assert_eq!(retry_wait(5, None, 0), 96 * hour);
        assert_eq!(retry_wait(6, None, 0), RETRY_MAX_SECS);
        assert_eq!(retry_wait(u32::MAX, None, 0), RETRY_MAX_SECS);
        // Jitter lengthens by less than a tenth, never shortens.
        let most = retry_wait(1, None, u16::MAX);
        assert!(most > 6 * hour && most < 6 * hour + 6 * hour / 10, "{most}");
        // A longer Retry-After wins; a shorter one never shortens the wait.
        let two_days = Duration::from_hours(48);
        assert_eq!(retry_wait(1, Some(two_days), 0), 48 * hour);
        assert_eq!(retry_wait(1, Some(Duration::from_mins(1)), 0), 6 * hour);
    }

    #[test]
    fn a_person_starts_at_most_ten_fetches_in_ten_minutes() {
        let limits = FeedLimits::default();
        let ada = OwnerId::new("ada").unwrap();
        let ben = OwnerId::new("ben").unwrap();
        for _ in 0..PERSON_FETCHES {
            assert!(limits.count_asked(&ada));
        }
        assert!(!limits.count_asked(&ada));
        assert!(limits.count_asked(&ben), "each person has their own");
    }
}
