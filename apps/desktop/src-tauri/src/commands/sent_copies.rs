//! Sent-copy outcomes by account and idempotency key, in memory only: kept for
//! an hour, at most 10 000, the oldest dropped first (the server's rules,
//! `crates/wemailit-server/src/api/send.rs`). `mail_sent_copy` answers from it;
//! after a restart or expiry it answers `not_found`.

use std::collections::{HashMap, VecDeque};

use super::wire::SentCopyView;

/// How long an outcome is kept, in seconds.
pub const SENT_COPY_TTL: i64 = 60 * 60;

/// Most outcomes kept.
pub const MAX_SENT_COPIES: usize = 10_000;

/// (account id, idempotency key).
pub type Key = (i64, String);

/// What is known about one send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// The message went out; this is its Sent copy so far.
    Copy(SentCopyView),
    /// The send ended with its outcome unknown.
    SendOutcomeUnknown,
}

impl Recorded {
    /// The copy, when the message went out.
    pub fn copy(self) -> Option<SentCopyView> {
        match self {
            Self::Copy(view) => Some(view),
            Self::SendOutcomeUnknown => None,
        }
    }
}

/// The outcomes (see the module docs).
#[derive(Debug, Default)]
pub struct Registry {
    map: HashMap<Key, (i64, Recorded)>,
    /// Keys in insertion order with their time; entries whose time no longer
    /// matches the map are stale and skipped.
    order: VecDeque<(Key, i64)>,
}

impl Registry {
    /// Records (or replaces) the outcome for `key` at `now` (Unix seconds).
    pub fn insert(&mut self, key: Key, copy: Recorded, now: i64) {
        self.prune(now);
        while self.map.len() >= MAX_SENT_COPIES && !self.map.contains_key(&key) {
            if !self.pop_oldest() {
                break;
            }
        }
        self.map.insert(key.clone(), (now, copy));
        self.order.push_back((key, now));
        if self.order.len() > 2 * MAX_SENT_COPIES {
            let map = &self.map;
            self.order
                .retain(|(k, t)| map.get(k).is_some_and(|(at, _)| at == t));
        }
    }

    /// The outcome for `key`, if recorded and not expired.
    pub fn get(&self, key: &Key, now: i64) -> Option<Recorded> {
        self.map
            .get(key)
            .filter(|(at, _)| at + SENT_COPY_TTL > now)
            .map(|(_, copy)| copy.clone())
    }

    fn pop_oldest(&mut self) -> bool {
        while let Some((k, t)) = self.order.pop_front() {
            if self.map.get(&k).is_some_and(|(at, _)| *at == t) {
                self.map.remove(&k);
                return true;
            }
        }
        false
    }

    fn prune(&mut self, now: i64) {
        while let Some((_, t)) = self.order.front() {
            if t + SENT_COPY_TTL > now {
                break;
            }
            if let Some((k, t)) = self.order.pop_front() {
                if self.map.get(&k).is_some_and(|(at, _)| *at == t) {
                    self.map.remove(&k);
                }
            }
        }
    }

    /// Forgets every outcome of `account` (removed).
    pub fn forget_account(&mut self, account: i64) {
        self.map.retain(|(a, _), _| *a != account);
        let map = &self.map;
        self.order.retain(|(k, _)| map.contains_key(k));
    }

    /// Recorded outcomes.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is recorded.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::wire::SentCopyStatus;
    use super::*;

    #[test]
    fn the_registry_expires_and_is_bounded() {
        let mut r = Registry::default();
        let key = |i: usize| (1, format!("k{i}"));
        let saved = Recorded::Copy(SentCopyView::status(SentCopyStatus::Saved));
        r.insert(key(0), saved.clone(), 0);
        assert_eq!(r.get(&key(0), SENT_COPY_TTL - 1), Some(saved.clone()));
        assert_eq!(r.get(&key(0), SENT_COPY_TTL), None);
        r.insert(key(0), Recorded::SendOutcomeUnknown, 10);
        assert_eq!(r.len(), 1);
        assert_eq!(r.get(&key(0), 11), Some(Recorded::SendOutcomeUnknown));
        for i in 1..=MAX_SENT_COPIES + 5 {
            r.insert(key(i), saved.clone(), 20);
        }
        assert_eq!(r.len(), MAX_SENT_COPIES);
        assert_eq!(r.get(&key(0), 21), None, "the oldest are dropped first");
        assert!(r.get(&key(MAX_SENT_COPIES + 5), 21).is_some());
        r.insert(key(0), saved, 20 + SENT_COPY_TTL);
        assert_eq!(r.len(), 1);
        assert!(!r.is_empty());
        // Another account's key is another entry.
        assert_eq!(r.get(&(2, "k0".to_owned()), 20 + SENT_COPY_TTL), None);
        r.insert((2, "k0".to_owned()), Recorded::SendOutcomeUnknown, 30);
        r.forget_account(1);
        assert_eq!(
            r.len(),
            1,
            "only the removed account's outcomes are forgotten"
        );
        assert!(r.get(&(2, "k0".to_owned()), 31).is_some());
    }
}
