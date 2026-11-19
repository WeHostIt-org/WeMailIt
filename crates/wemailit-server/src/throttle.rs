//! In-memory throttling of sign-in and setup-code attempts.
//!
//! Two mechanisms:
//!
//! - **Per-IP fixed windows** ([`WindowLimit`]): at most `max` events per window per
//!   client address (IPv6 grouped by /64).
//! - **Per-account backoff** ([`BackoffPolicy`]): after `free_failures` consecutive
//!   failed passwords for one email address, that address is locked for
//!   `base * 2^(extra failures)` seconds, capped at `max`. Attempts while locked are
//!   refused without checking the password and do not extend the lock. A success
//!   clears the counter; failures are forgotten after `forget_after` seconds.
//!   Accounts are keyed by the normalised email address *as typed*, whether or not
//!   such an account exists, so the lock behaves identically for unknown addresses.
//!
//! The numbers live in [`Policies::default`]. State is per process and resets on
//! restart; WeMailIt runs as a single instance. Each map is capped at
//! [`MAX_ENTRIES`]; when full, expired entries are dropped first and then entries
//! that are not currently locked.

use std::collections::HashMap;
use std::sync::Mutex;

/// Upper bound on tracked keys per map.
pub const MAX_ENTRIES: usize = 100_000;

/// At most `max` events per `window` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLimit {
    /// Events allowed per window.
    pub max: u32,
    /// Window length in seconds.
    pub window: i64,
}

/// Lockout with exponential backoff after repeated failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    /// Failures allowed before the first lock.
    pub free_failures: u32,
    /// Length of the first lock in seconds.
    pub base: i64,
    /// Longest lock in seconds.
    pub max: i64,
    /// Seconds after the last failure when the counter resets.
    pub forget_after: i64,
}

impl BackoffPolicy {
    /// Lock length after `failures` consecutive failures, or 0 if not locked.
    pub fn lock_seconds(&self, failures: u32) -> i64 {
        if failures < self.free_failures {
            return 0;
        }
        let doublings = (failures - self.free_failures).min(30);
        self.base.saturating_mul(1i64 << doublings).min(self.max)
    }
}

/// The throttling numbers for every protected operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policies {
    /// `POST /auth/login`: all attempts per IP.
    pub login_ip_attempts: WindowLimit,
    /// `POST /auth/login` and `POST /auth/password`: failed attempts per IP.
    pub login_ip_failures: WindowLimit,
    /// Per-account lockout for normal sign-in and password changes.
    pub login_account: BackoffPolicy,
    /// `POST /auth/recovery`: all attempts per IP.
    pub recovery_ip_attempts: WindowLimit,
    /// Per-account lockout for the recovery sign-in.
    pub recovery_account: BackoffPolicy,
    /// `POST /setup/session`: all attempts per IP.
    pub setup_ip_attempts: WindowLimit,
}

impl Default for Policies {
    fn default() -> Self {
        Self {
            login_ip_attempts: WindowLimit {
                max: 60,
                window: 60,
            },
            login_ip_failures: WindowLimit {
                max: 30,
                window: 15 * 60,
            },
            login_account: BackoffPolicy {
                free_failures: 5,
                base: 30,
                max: 15 * 60,
                forget_after: 24 * 3600,
            },
            recovery_ip_attempts: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
            recovery_account: BackoffPolicy {
                free_failures: 3,
                base: 60,
                max: 60 * 60,
                forget_after: 24 * 3600,
            },
            setup_ip_attempts: WindowLimit {
                max: 10,
                window: 15 * 60,
            },
        }
    }
}

/// Which counter a key belongs to. Each scope has its own namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Sign-in attempts per IP.
    LoginIpAttempts,
    /// Failed sign-ins per IP.
    LoginIpFailures,
    /// Failed sign-ins per account.
    LoginAccount,
    /// Recovery attempts per IP.
    RecoveryIpAttempts,
    /// Failed recovery sign-ins per account.
    RecoveryAccount,
    /// Setup code attempts per IP.
    SetupIpAttempts,
}

#[derive(Debug, Clone, Copy)]
struct Window {
    start: i64,
    count: u32,
}

#[derive(Debug, Clone, Copy)]
struct Backoff {
    failures: u32,
    last_failure: i64,
    locked_until: i64,
}

#[derive(Debug, Default)]
struct State {
    windows: HashMap<(Scope, String), Window>,
    backoffs: HashMap<(Scope, String), Backoff>,
}

/// Seconds the client should wait before retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryAfter(pub i64);

/// The throttle state.
#[derive(Debug, Default)]
pub struct Throttle {
    /// The numbers in force.
    pub policies: Policies,
    state: Mutex<State>,
}

impl Throttle {
    /// A throttle with the given numbers.
    pub fn new(policies: Policies) -> Self {
        Self {
            policies,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock only means another request panicked while holding it; the
        // counters are still usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Counts one event against `limit` and refuses it if the window is full.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when the limit is reached.
    pub fn hit(
        &self,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let mut st = self.lock();
        if st.windows.len() >= MAX_ENTRIES {
            st.windows.retain(|_, w| now - w.start < limit.window);
            if st.windows.len() >= MAX_ENTRIES {
                st.windows.clear();
            }
        }
        let w = st.windows.entry((scope, key.to_owned())).or_insert(Window {
            start: now,
            count: 0,
        });
        if now - w.start >= limit.window {
            *w = Window {
                start: now,
                count: 0,
            };
        }
        if w.count >= limit.max {
            return Err(RetryAfter((w.start + limit.window - now).max(1)));
        }
        w.count += 1;
        Ok(())
    }

    /// Checks a window without counting.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] when the limit is reached.
    pub fn check(
        &self,
        scope: Scope,
        key: &str,
        limit: WindowLimit,
        now: i64,
    ) -> Result<(), RetryAfter> {
        let st = self.lock();
        match st.windows.get(&(scope, key.to_owned())) {
            Some(w) if now - w.start < limit.window && w.count >= limit.max => {
                Err(RetryAfter((w.start + limit.window - now).max(1)))
            }
            _ => Ok(()),
        }
    }

    /// Refuses the attempt if the account is locked.
    ///
    /// # Errors
    ///
    /// [`RetryAfter`] while locked.
    pub fn check_account(&self, scope: Scope, key: &str, now: i64) -> Result<(), RetryAfter> {
        let st = self.lock();
        match st.backoffs.get(&(scope, key.to_owned())) {
            Some(b) if b.locked_until > now => Err(RetryAfter(b.locked_until - now)),
            _ => Ok(()),
        }
    }

    /// Records a failed password for an account. Returns the lock length in seconds
    /// if this failure started a lock.
    pub fn account_failure(
        &self,
        scope: Scope,
        key: &str,
        policy: BackoffPolicy,
        now: i64,
    ) -> Option<i64> {
        let mut st = self.lock();
        if st.backoffs.len() >= MAX_ENTRIES {
            st.backoffs
                .retain(|_, b| b.locked_until > now || now - b.last_failure < policy.forget_after);
            if st.backoffs.len() >= MAX_ENTRIES {
                st.backoffs.retain(|_, b| b.locked_until > now);
            }
        }
        let b = st
            .backoffs
            .entry((scope, key.to_owned()))
            .or_insert(Backoff {
                failures: 0,
                last_failure: now,
                locked_until: 0,
            });
        if now - b.last_failure >= policy.forget_after {
            b.failures = 0;
        }
        b.failures = b.failures.saturating_add(1);
        b.last_failure = now;
        let lock = policy.lock_seconds(b.failures);
        if lock > 0 {
            b.locked_until = now + lock;
            Some(lock)
        } else {
            None
        }
    }

    /// Clears an account's failure counter after a successful sign-in.
    pub fn account_success(&self, scope: Scope, key: &str) {
        self.lock().backoffs.remove(&(scope, key.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: WindowLimit = WindowLimit { max: 3, window: 60 };

    #[test]
    fn window_limit() {
        let t = Throttle::default();
        for _ in 0..3 {
            t.hit(Scope::LoginIpAttempts, "a", LIMIT, 100).unwrap();
        }
        assert_eq!(
            t.hit(Scope::LoginIpAttempts, "a", LIMIT, 110),
            Err(RetryAfter(50))
        );
        assert!(t.check(Scope::LoginIpAttempts, "a", LIMIT, 110).is_err());
        // Other keys and scopes are independent.
        t.hit(Scope::LoginIpAttempts, "b", LIMIT, 110).unwrap();
        t.hit(Scope::SetupIpAttempts, "a", LIMIT, 110).unwrap();
        // A new window starts after the old one ends.
        t.hit(Scope::LoginIpAttempts, "a", LIMIT, 160).unwrap();
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let p = Policies::default().login_account;
        assert_eq!(p.lock_seconds(4), 0);
        assert_eq!(p.lock_seconds(5), 30);
        assert_eq!(p.lock_seconds(6), 60);
        assert_eq!(p.lock_seconds(9), 480);
        assert_eq!(p.lock_seconds(10), 900);
        assert_eq!(p.lock_seconds(1000), 900);
    }

    #[test]
    fn account_lock_lifecycle() {
        let t = Throttle::default();
        let p = Policies::default().login_account;
        for i in 0..4 {
            assert_eq!(
                t.account_failure(Scope::LoginAccount, "x", p, 1000 + i),
                None
            );
        }
        assert_eq!(
            t.account_failure(Scope::LoginAccount, "x", p, 1004),
            Some(30)
        );
        assert_eq!(
            t.check_account(Scope::LoginAccount, "x", 1010),
            Err(RetryAfter(24))
        );
        assert!(t.check_account(Scope::LoginAccount, "x", 1034).is_ok());
        assert_eq!(
            t.account_failure(Scope::LoginAccount, "x", p, 1040),
            Some(60)
        );
        t.account_success(Scope::LoginAccount, "x");
        assert!(t.check_account(Scope::LoginAccount, "x", 1041).is_ok());
        assert_eq!(t.account_failure(Scope::LoginAccount, "x", p, 1042), None);
        // Forgotten after a day.
        for i in 0..3 {
            t.account_failure(Scope::LoginAccount, "x", p, 1043 + i);
        }
        // The last failure was at 1045; a day later the counter starts over.
        assert_eq!(
            t.account_failure(Scope::LoginAccount, "x", p, 1045 + 86_400),
            None
        );
    }
}
