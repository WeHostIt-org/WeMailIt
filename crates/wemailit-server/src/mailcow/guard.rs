//! The failure guard: Mailcow bans an address after 10 refused API keys in 10
//! minutes (`netfilter`: `max_attempts: 10`, `retry_window: 600`, a ban of 30
//! minutes or more that also cuts off IMAP and SMTP from that address). WeMailIt
//! must never come near that.
//!
//! Two rules, both enforced before a request is sent:
//!
//! 1. **Counting.** Every refused key (HTTP 401) is counted with its time. Once
//!    [`MAX_REFUSALS`] fall within [`WINDOW_SECONDS`], no request goes to Mailcow
//!    until the oldest of them is older than the window, whatever asks: a page, a
//!    Test, People. The answer is `429` with the seconds to wait.
//! 2. **No automatic retry.** A 401 for the *stored* key marks it refused in the
//!    database (`mailcow_control.key_refused_at`). From then on nothing calls
//!    Mailcow with that key by itself: page reads and People get "the key was
//!    refused" without a request, until an administrator presses Test (one
//!    request, counted as above) or saves another key. Nothing ever repeats a
//!    refused request on its own.
//!
//! The count lives in memory: a restart forgets it, but the refused mark is
//! stored, so a restart does not bring automatic requests back.

use std::collections::VecDeque;

/// Refused keys allowed within [`WINDOW_SECONDS`] before every request is held
/// back. Mailcow bans at 10; other WeMailIt traffic from the same address (IMAP
/// sign-ins with a wrong password count in the same `netfilter` window) needs
/// room too.
pub const MAX_REFUSALS: usize = 3;

/// The window Mailcow counts in (`retry_window: 600`).
pub const WINDOW_SECONDS: i64 = 600;

/// Refused keys and when.
#[derive(Debug, Default)]
pub struct Guard {
    refusals: VecDeque<i64>,
}

impl Guard {
    /// `Ok` when a request may go out now; otherwise the seconds to wait.
    ///
    /// # Errors
    ///
    /// The seconds until a request may go out again.
    pub fn check(&mut self, now: i64) -> Result<(), i64> {
        self.forget_old(now);
        if self.refusals.len() >= MAX_REFUSALS {
            let oldest = self.refusals.front().copied().unwrap_or(now);
            return Err((oldest + WINDOW_SECONDS - now).max(1));
        }
        Ok(())
    }

    /// Records a refused key (HTTP 401).
    pub fn refused(&mut self, now: i64) {
        self.forget_old(now);
        self.refusals.push_back(now);
    }

    /// Refused keys within the window.
    pub fn recent(&mut self, now: i64) -> usize {
        self.forget_old(now);
        self.refusals.len()
    }

    fn forget_old(&mut self, now: i64) {
        while self
            .refusals
            .front()
            .is_some_and(|t| *t <= now - WINDOW_SECONDS)
        {
            self.refusals.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_back_well_before_the_ban() {
        let mut g = Guard::default();
        assert!(g.check(1000).is_ok());
        g.refused(1000);
        g.refused(1010);
        assert!(g.check(1020).is_ok());
        g.refused(1020);
        assert_eq!(g.check(1030), Err(570));
        assert_eq!(g.check(1599), Err(1));
        // The first refusal leaves the window.
        assert!(g.check(1600).is_ok());
        assert_eq!(g.recent(1600), 2);
    }

    // Mailcow bans at 10 refusals in its window: stay well below, in the same window.
    const _: () = assert!(MAX_REFUSALS < 10 && WINDOW_SECONDS == 600);
}
