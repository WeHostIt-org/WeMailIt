//! What [`render_html`](crate::OwnerHandle::render_html) found for recently
//! shown messages, so that a message is not parsed and sanitised again on
//! every open (a message that is refused stays refused cheaply, and the
//! reading pane's two requests, the text with the status and the frame
//! document, share one sanitisation).
//!
//! Entries are keyed by the owner, the message id and the body's version (its
//! length and a keyed hash of its bytes, with a key chosen at random when the
//! engine starts). A lookup happens only after the owner's own, scoped load of
//! the message succeeded, and must match all three, so an entry can never
//! answer for another person or for other content. Entries of an owner are
//! dropped when one of their accounts is removed or a sync removes messages;
//! the rest age out (least recently used first) within an entry and a byte cap,
//! and each owner may use at most a share of either ([`OWNER_SHARE`]): an owner
//! over their share loses their own oldest entries, never someone else's.
//!
//! A timed-out sanitisation is remembered only for a while (the machine may
//! just have been busy): [`TIMED_OUT_TTLS`] gives 10 seconds the first time,
//! then 1 minute, then 10 minutes for every further time-out of the same
//! message at the same body version in a row. A message that always times out
//! therefore holds a display slot (about three seconds each try) less and less
//! often. The count starts again when the body changes, when the message is
//! shown or refused for another reason, or when its entry is evicted; an
//! expired time-out stays in the cache (answering nothing) only to carry the
//! count. Each new try is also charged to the owner's display budget, a
//! time-out several times over (see `engine.rs`).
//!
//! An outcome computed while an owner's entries were flushed (an account
//! removed during the work) is not remembered: [`HtmlCache::put`] takes the
//! [`HtmlCache::epoch`] read before the work started and skips the insert when
//! any flush happened since (of any owner: simpler, and only costs a
//! sanitisation).

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::html::HtmlProblem;
use crate::model::{HtmlOutcome, MessageId};
use crate::owner::OwnerId;

/// Most entries kept.
pub(crate) const MAX_ENTRIES: usize = 1024;

/// Most bytes kept, all entries together (sanitised HTML plus a fixed
/// overhead per entry).
pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Each owner may use at most this fraction (1/n) of the entries and bytes.
pub(crate) const OWNER_SHARE: usize = 4;

/// Largest sanitised HTML kept in an entry (a quarter of an owner's share of
/// bytes); for a larger result only its status and counts are kept, and
/// showing it sanitises again, charged to the owner's display budget.
pub(crate) const MAX_ENTRY_HTML: usize = MAX_BYTES / OWNER_SHARE / 4;

/// How long a timed-out outcome is remembered: the first time-out of a
/// message at a body version, the second in a row, and the third and every
/// later one.
pub(crate) const TIMED_OUT_TTLS: [Duration; 3] = [
    Duration::from_secs(10),
    Duration::from_mins(1),
    Duration::from_mins(10),
];

/// Bytes counted for an entry besides its HTML.
const ENTRY_OVERHEAD: usize = 256;

/// The cache's caps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caps {
    pub entries: usize,
    pub bytes: usize,
    pub owner_entries: usize,
    pub owner_bytes: usize,
    pub entry_html: usize,
    pub timed_out_ttls: [Duration; 3],
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            entries: MAX_ENTRIES,
            bytes: MAX_BYTES,
            owner_entries: MAX_ENTRIES / OWNER_SHARE,
            owner_bytes: MAX_BYTES / OWNER_SHARE,
            entry_html: MAX_ENTRY_HTML,
            timed_out_ttls: TIMED_OUT_TTLS,
        }
    }
}

/// A message body's version: its length and keyed hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Version {
    len: usize,
    hash: u64,
}

impl Version {
    /// The version of the same message shown with its embedded pictures held
    /// back (Junk): remembered apart from the ordinary outcome.
    pub(crate) fn held(self) -> Self {
        Self {
            len: self.len,
            hash: self.hash ^ 0x6a75_6e6b_6865_6c64,
        }
    }
}

/// What is remembered of one outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Remembered {
    /// The whole outcome.
    Outcome(HtmlOutcome),
    /// Shown, but too large to keep: the counts only.
    ShownNotKept {
        remote_images_blocked: u32,
        images_removed: u32,
    },
}

#[derive(Debug)]
struct Entry {
    version: Version,
    remembered: Remembered,
    bytes: usize,
    used: u64,
    /// When a timed-out outcome stops answering.
    expires: Option<Instant>,
    /// Time-outs of this message at this version in a row, this one included
    /// (0 for any other outcome).
    timeouts: u32,
}

/// One owner's use of the cache.
#[derive(Debug, Default, Clone, Copy)]
struct Usage {
    entries: usize,
    bytes: usize,
}

type Key = (OwnerId, MessageId);

#[derive(Debug, Default)]
struct State {
    entries: HashMap<Key, Entry>,
    bytes: usize,
    owners: HashMap<OwnerId, Usage>,
    clock: u64,
    /// Flushes so far ([`HtmlCache::epoch`]).
    epoch: u64,
}

impl State {
    fn remove(&mut self, key: &Key) -> Option<Entry> {
        let entry = self.entries.remove(key)?;
        self.bytes -= entry.bytes;
        if let Some(usage) = self.owners.get_mut(&key.0) {
            usage.entries -= 1;
            usage.bytes -= entry.bytes;
            if usage.entries == 0 {
                self.owners.remove(&key.0);
            }
        }
        Some(entry)
    }

    fn insert(&mut self, key: Key, entry: Entry) {
        self.bytes += entry.bytes;
        let usage = self.owners.entry(key.0.clone()).or_default();
        usage.entries += 1;
        usage.bytes += entry.bytes;
        self.entries.insert(key, entry);
    }

    /// The least recently used entry (of `owner` only, when given).
    fn oldest(&self, owner: Option<&OwnerId>) -> Option<Key> {
        self.entries
            .iter()
            .filter(|((o, _), _)| owner.is_none_or(|owner| o == owner))
            .min_by_key(|(_, e)| e.used)
            .map(|(k, _)| k.clone())
    }
}

/// The cache (see the module docs).
#[derive(Debug)]
pub(crate) struct HtmlCache {
    state: Mutex<State>,
    keys: RandomState,
    caps: Caps,
}

impl Default for HtmlCache {
    fn default() -> Self {
        Self::new(Caps::default())
    }
}

impl HtmlCache {
    pub(crate) fn new(caps: Caps) -> Self {
        Self {
            state: Mutex::new(State::default()),
            keys: RandomState::new(),
            caps,
        }
    }

    /// The flush count, to pass to [`HtmlCache::put`] for work starting now.
    pub(crate) fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The version of a message body.
    pub(crate) fn version(&self, raw: &[u8]) -> Version {
        let mut h = self.keys.build_hasher();
        h.write(raw);
        Version {
            len: raw.len(),
            hash: h.finish(),
        }
    }

    /// What is remembered for this owner's message at this version.
    pub(crate) fn get(
        &self,
        owner: &OwnerId,
        id: MessageId,
        version: Version,
    ) -> Option<Remembered> {
        self.get_at(owner, id, version, Instant::now())
    }

    fn get_at(
        &self,
        owner: &OwnerId,
        id: MessageId,
        version: Version,
        now: Instant,
    ) -> Option<Remembered> {
        let mut state = self.lock();
        state.clock += 1;
        let clock = state.clock;
        let key = (owner.clone(), id);
        let entry = state.entries.get_mut(&key)?;
        if entry.version != version {
            return None;
        }
        if entry.expires.is_some_and(|at| now >= at) {
            // Kept (it answers nothing) to carry the time-out count.
            return None;
        }
        entry.used = clock;
        Some(entry.remembered.clone())
    }

    /// Remembers `outcome` for this owner's message at this version, unless a
    /// flush happened since `epoch` was read ([`HtmlCache::epoch`]).
    pub(crate) fn put(
        &self,
        owner: &OwnerId,
        id: MessageId,
        version: Version,
        epoch: u64,
        outcome: &HtmlOutcome,
    ) {
        self.put_at(owner, id, version, epoch, outcome, Instant::now());
    }

    fn put_at(
        &self,
        owner: &OwnerId,
        id: MessageId,
        version: Version,
        epoch: u64,
        outcome: &HtmlOutcome,
        now: Instant,
    ) {
        // The document and the remote picture addresses it lists.
        let shown_bytes = |safe: &crate::SafeHtml| {
            safe.html
                .len()
                .saturating_add(crate::html::listed_bytes(safe))
        };
        let remembered = match outcome {
            HtmlOutcome::Shown(safe) if shown_bytes(safe) > self.caps.entry_html => {
                Remembered::ShownNotKept {
                    remote_images_blocked: safe.remote_images_blocked,
                    images_removed: safe.images_removed,
                }
            }
            other => Remembered::Outcome(other.clone()),
        };
        let timed_out = matches!(outcome, HtmlOutcome::NotShown(HtmlProblem::TimedOut));
        let bytes = ENTRY_OVERHEAD
            + owner.as_str().len()
            + match &remembered {
                Remembered::Outcome(HtmlOutcome::Shown(safe)) => shown_bytes(safe),
                _ => 0,
            };
        let mut state = self.lock();
        if state.epoch != epoch {
            return;
        }
        state.clock += 1;
        let used = state.clock;
        let key = (owner.clone(), id);
        let earlier = state.remove(&key);
        let (timeouts, expires) = if timed_out {
            // In a row: the entry it replaces timed out too, at this version.
            let before = earlier
                .filter(|e| e.version == version)
                .map_or(0, |e| e.timeouts);
            let timeouts = before.saturating_add(1);
            let step = usize::try_from(timeouts - 1)
                .unwrap_or(usize::MAX)
                .min(self.caps.timed_out_ttls.len() - 1);
            (timeouts, Some(now + self.caps.timed_out_ttls[step]))
        } else {
            (0, None)
        };
        state.insert(
            key,
            Entry {
                version,
                remembered,
                bytes,
                used,
                expires,
                timeouts,
            },
        );
        // The owner's share first, from their own oldest entries (the new one
        // is the newest, so it goes last).
        while state.owners.get(owner).is_some_and(|u| {
            u.entries > self.caps.owner_entries.max(1) || u.bytes > self.caps.owner_bytes
        }) {
            let Some(oldest) = state.oldest(Some(owner)) else {
                break;
            };
            state.remove(&oldest);
        }
        while state.entries.len() > self.caps.entries || state.bytes > self.caps.bytes {
            let Some(oldest) = state.oldest(None) else {
                break;
            };
            state.remove(&oldest);
        }
    }

    /// Drops every entry of `owner`.
    pub(crate) fn forget_owner(&self, owner: &OwnerId) {
        let mut state = self.lock();
        state.epoch += 1;
        let keys: Vec<Key> = state
            .entries
            .keys()
            .filter(|(o, _)| o == owner)
            .cloned()
            .collect();
        for key in keys {
            state.remove(&key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.lock().bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::SafeHtml;

    fn owner(s: &str) -> OwnerId {
        OwnerId::new(s).unwrap()
    }

    fn shown(html: &str) -> HtmlOutcome {
        HtmlOutcome::Shown(SafeHtml {
            html: html.to_owned(),
            remote_images_blocked: 1,
            images_removed: 2,
            ..SafeHtml::default()
        })
    }

    fn caps(entries: usize, bytes: usize, entry_html: usize) -> Caps {
        Caps {
            entries,
            bytes,
            owner_entries: entries,
            owner_bytes: bytes,
            entry_html,
            timed_out_ttls: TIMED_OUT_TTLS,
        }
    }

    #[test]
    fn entries_answer_only_their_owner_message_and_version() {
        let c = HtmlCache::default();
        let (a, b) = (owner("alice"), owner("bob"));
        let v1 = c.version(b"body one");
        let v2 = c.version(b"body two");
        assert_ne!(v1, v2);
        c.put(&a, MessageId(1), v1, 0, &shown("<p>a</p>"));
        assert_eq!(
            c.get(&a, MessageId(1), v1),
            Some(Remembered::Outcome(shown("<p>a</p>")))
        );
        assert_eq!(c.get(&b, MessageId(1), v1), None, "another owner");
        assert_eq!(c.get(&a, MessageId(2), v1), None, "another message");
        assert_eq!(c.get(&a, MessageId(1), v2), None, "another body");
    }

    #[test]
    fn large_results_keep_only_their_counts_and_caps_evict_the_oldest() {
        let c = HtmlCache::new(caps(3, 4 * ENTRY_OVERHEAD + 100, 10));
        let a = owner("alice");
        let v = c.version(b"x");
        c.put(&a, MessageId(1), v, 0, &shown("01234567890"));
        assert_eq!(
            c.get(&a, MessageId(1), v),
            Some(Remembered::ShownNotKept {
                remote_images_blocked: 1,
                images_removed: 2
            })
        );
        for id in 2..=5 {
            c.put(&a, MessageId(id), v, 0, &HtmlOutcome::NoHtml);
        }
        assert_eq!(c.len(), 3);
        assert_eq!(c.get(&a, MessageId(1), v), None, "the oldest went first");
        assert!(c.bytes() <= 4 * ENTRY_OVERHEAD + 100);
        // Bytes: two entries with HTML do not fit.
        let c = HtmlCache::new(caps(10, 2 * ENTRY_OVERHEAD + 30, 1000));
        c.put(&a, MessageId(1), v, 0, &shown(&"x".repeat(20)));
        c.put(&a, MessageId(2), v, 0, &shown(&"y".repeat(20)));
        assert_eq!(c.len(), 1);
        assert!(c.get(&a, MessageId(2), v).is_some());
    }

    #[test]
    fn forgetting_an_owner_drops_only_their_entries() {
        let c = HtmlCache::default();
        let (a, b) = (owner("alice"), owner("bob"));
        let v = c.version(b"x");
        c.put(&a, MessageId(1), v, 0, &HtmlOutcome::NoHtml);
        c.put(&b, MessageId(1), v, 0, &HtmlOutcome::NoHtml);
        c.forget_owner(&a);
        assert_eq!(c.get(&a, MessageId(1), v), None);
        assert!(c.get(&b, MessageId(1), v).is_some());
        assert_eq!(c.bytes(), ENTRY_OVERHEAD + "bob".len());
    }

    /// Work that started before an account was removed does not put a dead
    /// entry back when it ends.
    #[test]
    fn outcomes_finished_after_a_flush_are_not_remembered() {
        let c = HtmlCache::default();
        let a = owner("alice");
        let v = c.version(b"x");
        let started = c.epoch();
        c.forget_owner(&a);
        c.put(&a, MessageId(1), v, started, &HtmlOutcome::NoHtml);
        assert_eq!(c.len(), 0);
        c.put(&a, MessageId(1), v, c.epoch(), &HtmlOutcome::NoHtml);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn timed_out_outcomes_are_remembered_briefly() {
        let a = owner("alice");
        let timed_out = HtmlOutcome::NotShown(HtmlProblem::TimedOut);
        let c = HtmlCache::default();
        let v = c.version(b"x");
        c.put(&a, MessageId(1), v, 0, &timed_out);
        assert_eq!(
            c.get(&a, MessageId(1), v),
            Some(Remembered::Outcome(timed_out.clone())),
            "within the time to live"
        );
        let c = HtmlCache::new(Caps {
            timed_out_ttls: [Duration::ZERO; 3],
            ..Caps::default()
        });
        c.put(&a, MessageId(1), v, 0, &timed_out);
        assert_eq!(c.get(&a, MessageId(1), v), None, "expired");
        // Kept only to count time-outs in a row: it holds no HTML.
        assert_eq!(c.bytes(), ENTRY_OVERHEAD + "alice".len());
        // Other refusals stay.
        c.put(
            &a,
            MessageId(2),
            v,
            0,
            &HtmlOutcome::NotShown(HtmlProblem::TooComplex),
        );
        assert!(c.get(&a, MessageId(2), v).is_some());
    }

    /// A message that keeps timing out is remembered longer each time (10 s,
    /// 1 min, then 10 min), so it holds a display slot less and less often;
    /// a new body version, another outcome or eviction starts again at 10 s.
    #[test]
    fn repeated_time_outs_are_remembered_longer() {
        let a = owner("alice");
        let timed_out = HtmlOutcome::NotShown(HtmlProblem::TimedOut);
        let c = HtmlCache::default();
        let v = c.version(b"x");
        let id = MessageId(1);
        let t0 = Instant::now();
        // Time-out n at `at`; remembered until exactly `at + ttl`.
        let lasts = |at: Instant, ttl: Duration| {
            c.put_at(&a, id, v, 0, &timed_out, at);
            assert!(c
                .get_at(&a, id, v, at + ttl.saturating_sub(Duration::from_millis(1)))
                .is_some());
            assert_eq!(c.get_at(&a, id, v, at + ttl), None, "expired after {ttl:?}");
            at + ttl
        };
        let t1 = lasts(t0, Duration::from_secs(10));
        let t2 = lasts(t1, Duration::from_mins(1));
        let t3 = lasts(t2, Duration::from_mins(10));
        let t4 = lasts(t3, Duration::from_mins(10));
        // A new body version starts again.
        let v2 = c.version(b"y");
        c.put_at(&a, id, v2, 0, &timed_out, t4);
        assert!(c.get_at(&a, id, v2, t4 + Duration::from_secs(9)).is_some());
        assert_eq!(c.get_at(&a, id, v2, t4 + Duration::from_secs(10)), None);
        // So does another outcome in between.
        c.put_at(&a, id, v2, 0, &timed_out, t4);
        c.put_at(&a, id, v2, 0, &HtmlOutcome::NoHtml, t4);
        c.put_at(&a, id, v2, 0, &timed_out, t4);
        assert_eq!(c.get_at(&a, id, v2, t4 + Duration::from_secs(10)), None);
        // And eviction (here: the owner's entries flushed).
        c.put_at(&a, id, v2, 0, &timed_out, t4);
        c.forget_owner(&a);
        c.put_at(&a, id, v2, c.epoch(), &timed_out, t4);
        assert_eq!(c.get_at(&a, id, v2, t4 + Duration::from_secs(10)), None);
        // Another message's count is its own.
        c.put_at(&a, MessageId(2), v2, c.epoch(), &timed_out, t4);
        assert_eq!(
            c.get_at(&a, MessageId(2), v2, t4 + Duration::from_secs(10)),
            None
        );
    }

    /// One owner filling the cache evicts only their own entries.
    #[test]
    fn each_owner_is_limited_to_a_share() {
        let c = HtmlCache::default();
        let (a, b) = (owner("alice"), owner("bob"));
        let v = c.version(b"x");
        for id in 0..10 {
            c.put(&b, MessageId(id), v, 0, &HtmlOutcome::NoHtml);
        }
        for id in 0..2 * i64::try_from(MAX_ENTRIES).unwrap() {
            c.put(&a, MessageId(id), v, 0, &HtmlOutcome::NoHtml);
        }
        for id in 0..10 {
            assert!(c.get(&b, MessageId(id), v).is_some(), "bob's {id}");
        }
        assert_eq!(c.len(), MAX_ENTRIES / OWNER_SHARE + 10);
        // Bytes: entries up to the per-entry size fill only the owner's share.
        let big = shown(&"x".repeat(MAX_ENTRY_HTML));
        for id in 0..8 {
            c.put(&a, MessageId(id), v, 0, &big);
        }
        assert!(c.bytes() <= MAX_BYTES / OWNER_SHARE + 10 * (ENTRY_OVERHEAD + 3));
        for id in 0..10 {
            assert!(c.get(&b, MessageId(id), v).is_some(), "bob's {id}");
        }
        // A larger result keeps only its counts.
        c.put(
            &a,
            MessageId(99),
            v,
            0,
            &shown(&"x".repeat(MAX_ENTRY_HTML + 1)),
        );
        assert!(matches!(
            c.get(&a, MessageId(99), v),
            Some(Remembered::ShownNotKept { .. })
        ));
    }
}
