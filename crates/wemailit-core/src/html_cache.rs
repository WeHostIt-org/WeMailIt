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
//! the rest age out (least recently used first) within an entry and a byte cap.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::Mutex;

use crate::model::{HtmlOutcome, MessageId};
use crate::owner::OwnerId;

/// Most entries kept.
pub(crate) const MAX_ENTRIES: usize = 1024;

/// Most bytes kept, all entries together (sanitised HTML plus a fixed
/// overhead per entry).
pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Largest sanitised HTML kept in an entry; for a larger result only its
/// status and counts are kept.
pub(crate) const MAX_ENTRY_HTML: usize = 8 * 1024 * 1024;

/// Bytes counted for an entry besides its HTML.
const ENTRY_OVERHEAD: usize = 256;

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
}

#[derive(Debug, Default)]
struct State {
    entries: HashMap<(OwnerId, MessageId), Entry>,
    bytes: usize,
    clock: u64,
}

/// The cache (see the module docs).
#[derive(Debug)]
pub(crate) struct HtmlCache {
    state: Mutex<State>,
    keys: RandomState,
    max_entries: usize,
    max_bytes: usize,
    max_entry_html: usize,
}

impl Default for HtmlCache {
    fn default() -> Self {
        Self::new(MAX_ENTRIES, MAX_BYTES, MAX_ENTRY_HTML)
    }
}

impl HtmlCache {
    pub(crate) fn new(max_entries: usize, max_bytes: usize, max_entry_html: usize) -> Self {
        Self {
            state: Mutex::new(State::default()),
            keys: RandomState::new(),
            max_entries,
            max_bytes,
            max_entry_html,
        }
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
        let entry = state.entries.get_mut(&(owner.clone(), id))?;
        if entry.version != version {
            return None;
        }
        entry.used = now;
        Some(entry.remembered.clone())
    }

    /// Remembers `outcome` for this owner's message at this version.
    pub(crate) fn put(
        &self,
        owner: &OwnerId,
        id: MessageId,
        version: Version,
        outcome: &HtmlOutcome,
    ) {
        let remembered = match outcome {
            HtmlOutcome::Shown(safe) if safe.html.len() > self.max_entry_html => {
                Remembered::ShownNotKept {
                    remote_images_blocked: safe.remote_images_blocked,
                    images_removed: safe.images_removed,
                }
            }
            other => Remembered::Outcome(other.clone()),
        };
        let bytes = ENTRY_OVERHEAD
            + owner.as_str().len()
            + match &remembered {
                Remembered::Outcome(HtmlOutcome::Shown(safe)) => safe.html.len(),
                _ => 0,
            };
        let mut state = self.lock();
        state.clock += 1;
        let used = state.clock;
        if let Some(old) = state.entries.remove(&(owner.clone(), id)) {
            state.bytes -= old.bytes;
        }
        state.bytes += bytes;
        state.entries.insert(
            (owner.clone(), id),
            Entry {
                version,
                remembered,
                bytes,
                used,
            },
        );
        while state.entries.len() > self.max_entries || state.bytes > self.max_bytes {
            let Some(oldest) = state
                .entries
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(e) = state.entries.remove(&oldest) {
                state.bytes -= e.bytes;
            }
        }
    }

    /// Drops every entry of `owner`.
    pub(crate) fn forget_owner(&self, owner: &OwnerId) {
        let mut state = self.lock();
        let mut freed = 0;
        state.entries.retain(|(o, _), e| {
            let keep = o != owner;
            if !keep {
                freed += e.bytes;
            }
            keep
        });
        state.bytes -= freed;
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

    #[test]
    fn entries_answer_only_their_owner_message_and_version() {
        let c = HtmlCache::default();
        let (a, b) = (owner("alice"), owner("bob"));
        let v1 = c.version(b"body one");
        let v2 = c.version(b"body two");
        assert_ne!(v1, v2);
        c.put(&a, MessageId(1), v1, &shown("<p>a</p>"));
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
        let c = HtmlCache::new(3, 4 * ENTRY_OVERHEAD + 100, 10);
        let a = owner("alice");
        let v = c.version(b"x");
        c.put(&a, MessageId(1), v, &shown("01234567890"));
        assert_eq!(
            c.get(&a, MessageId(1), v),
            Some(Remembered::ShownNotKept {
                remote_images_blocked: 1,
                images_removed: 2
            })
        );
        for id in 2..=5 {
            c.put(&a, MessageId(id), v, &HtmlOutcome::NoHtml);
        }
        assert_eq!(c.len(), 3);
        assert_eq!(c.get(&a, MessageId(1), v), None, "the oldest went first");
        assert!(c.bytes() <= 4 * ENTRY_OVERHEAD + 100);
        // Bytes: two entries with HTML do not fit.
        let c = HtmlCache::new(10, 2 * ENTRY_OVERHEAD + 30, 1000);
        c.put(&a, MessageId(1), v, &shown(&"x".repeat(20)));
        c.put(&a, MessageId(2), v, &shown(&"y".repeat(20)));
        assert_eq!(c.len(), 1);
        assert!(c.get(&a, MessageId(2), v).is_some());
    }

    #[test]
    fn forgetting_an_owner_drops_only_their_entries() {
        let c = HtmlCache::default();
        let (a, b) = (owner("alice"), owner("bob"));
        let v = c.version(b"x");
        c.put(&a, MessageId(1), v, &HtmlOutcome::NoHtml);
        c.put(&b, MessageId(1), v, &HtmlOutcome::NoHtml);
        c.forget_owner(&a);
        assert_eq!(c.get(&a, MessageId(1), v), None);
        assert!(c.get(&b, MessageId(1), v).is_some());
        assert_eq!(c.bytes(), ENTRY_OVERHEAD + "bob".len());
    }
}
