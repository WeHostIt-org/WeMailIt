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
//! A timed-out sanitisation is remembered only for [`TIMED_OUT_TTL`] (the
//! machine may just have been busy), long enough that a message that always
//! times out is not sanitised again in a tight loop; each new try is charged
//! to the owner's display budget like any other sanitisation.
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

/// How long a timed-out outcome is remembered.
pub(crate) const TIMED_OUT_TTL: Duration = Duration::from_secs(10);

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
    pub timed_out_ttl: Duration,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            entries: MAX_ENTRIES,
            bytes: MAX_BYTES,
            owner_entries: MAX_ENTRIES / OWNER_SHARE,
            owner_bytes: MAX_BYTES / OWNER_SHARE,
            entry_html: MAX_ENTRY_HTML,
            timed_out_ttl: TIMED_OUT_TTL,
        }
    }
}

/// A message body's version: its length and keyed hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Version {
    len: usize,
    hash: u64,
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
    /// When a timed-out outcome is forgotten.
    expires: Option<Instant>,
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
        let mut state = self.lock();
        state.clock += 1;
        let now = state.clock;
        let key = (owner.clone(), id);
        let entry = state.entries.get_mut(&key)?;
        if entry.version != version {
            return None;
        }
        if entry.expires.is_some_and(|at| Instant::now() >= at) {
            state.remove(&key);
            return None;
        }
        entry.used = now;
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
        let remembered = match outcome {
            HtmlOutcome::Shown(safe) if safe.html.len() > self.caps.entry_html => {
                Remembered::ShownNotKept {
                    remote_images_blocked: safe.remote_images_blocked,
                    images_removed: safe.images_removed,
                }
            }
            other => Remembered::Outcome(other.clone()),
        };
        let expires = matches!(outcome, HtmlOutcome::NotShown(HtmlProblem::TimedOut))
            .then(|| Instant::now() + self.caps.timed_out_ttl);
        let bytes = ENTRY_OVERHEAD
            + owner.as_str().len()
            + match &remembered {
                Remembered::Outcome(HtmlOutcome::Shown(safe)) => safe.html.len(),
                _ => 0,
            };
        let mut state = self.lock();
        if state.epoch != epoch {
            return;
        }
        state.clock += 1;
        let used = state.clock;
        let key = (owner.clone(), id);
        state.remove(&key);
        state.insert(
            key,
            Entry {
                version,
                remembered,
                bytes,
                used,
                expires,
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
        })
    }

    fn caps(entries: usize, bytes: usize, entry_html: usize) -> Caps {
        Caps {
            entries,
            bytes,
            owner_entries: entries,
            owner_bytes: bytes,
            entry_html,
            timed_out_ttl: TIMED_OUT_TTL,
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
            timed_out_ttl: Duration::ZERO,
            ..Caps::default()
        });
        c.put(&a, MessageId(1), v, 0, &timed_out);
        assert_eq!(c.get(&a, MessageId(1), v), None, "expired");
        assert_eq!((c.len(), c.bytes()), (0, 0));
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
