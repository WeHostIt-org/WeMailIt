//! Password hashing (Argon2id) and the password policy.
//!
//! # Parameters
//!
//! Argon2id, version 0x13, memory 19 MiB (`m=19456`), 2 iterations (`t=2`), 1 lane
//! (`p=1`), 16-byte random salt, 32-byte output. These are the OWASP Password Storage
//! Cheat Sheet's recommended minimum for Argon2id and the `argon2` crate's defaults.
//! They are stored in each PHC string, so raising them later only affects new hashes;
//! [`needs_rehash`] lets sign-in upgrade old hashes transparently.
//!
//! Hashing runs on Tokio's blocking pool, and [`Hasher`] limits how many hashes run at
//! once so a burst of sign-in attempts cannot exhaust memory (each hash allocates the
//! full 19 MiB).
//!
//! # Lanes
//!
//! The permits are split into [`Lane`]s with their own permits and their own bounded
//! wait queue ([`HashLimits::default`]: anonymous sign-in 2 permits / 8 waiters,
//! recovery 1 / 2, authenticated work 1 / 16; 4 permits in total, as before). A
//! request that finds its lane's queue full, or waits longer than
//! [`HashLimits::max_wait`], fails at once with [`HashError::Busy`] (answered as
//! `429 rate_limited` with `Retry-After`) instead of queueing without bound. A flood
//! of anonymous sign-ins therefore cannot delay the administrator's recovery sign-in
//! or a signed-in person's password change. The permit is held until the blocking
//! computation finishes, even if the client disconnects.
//!
//! # Policy
//!
//! Following NIST SP 800-63B rather than composition rules: at least 12 characters
//! (Unicode scalar values, matching the setup page's hint), at most 256 characters,
//! not only whitespace, and not equal to the account's email address. The strength
//! meter in the UI is advice only; the server enforces exactly these rules.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use argon2::{
    password_hash::{PasswordHasher as _, PasswordVerifier as _},
    Algorithm, Argon2, Params, Version,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use crate::crypto::random_bytes;

/// Minimum password length in characters.
pub const MIN_LENGTH: usize = 12;
/// Maximum password length in characters (bounds hashing cost of huge inputs).
pub const MAX_LENGTH: usize = 256;

const M_COST_KIB: u32 = 19 * 1024;
const T_COST: u32 = 2;
const P_COST: u32 = 1;

/// The PHC parameter prefix every current hash starts with.
const CURRENT_PREFIX: &str = "$argon2id$v=19$m=19456,t=2,p=1$";

fn argon2() -> Result<Argon2<'static>> {
    let params = Params::new(M_COST_KIB, T_COST, P_COST, Some(32))
        .map_err(|e| anyhow!("invalid Argon2 parameters: {e}"))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Why a password was refused by the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyViolation {
    /// Fewer than [`MIN_LENGTH`] characters.
    TooShort,
    /// More than [`MAX_LENGTH`] characters.
    TooLong,
    /// Only whitespace.
    Blank,
    /// Same as the email address.
    SameAsEmail,
}

impl PolicyViolation {
    /// A message for the person choosing the password.
    pub fn message(self) -> String {
        match self {
            Self::TooShort => format!("Use at least {MIN_LENGTH} characters."),
            Self::TooLong => format!("Use at most {MAX_LENGTH} characters."),
            Self::Blank => "The password cannot be only spaces.".to_owned(),
            Self::SameAsEmail => "The password cannot be your email address.".to_owned(),
        }
    }
}

/// Checks `password` against the policy.
///
/// # Errors
///
/// Returns the first rule the password breaks.
pub fn check_policy(password: &str, email: &str) -> Result<(), PolicyViolation> {
    let chars = password.chars().count();
    if password.trim().is_empty() && !password.is_empty() {
        return Err(PolicyViolation::Blank);
    }
    if chars < MIN_LENGTH {
        return Err(PolicyViolation::TooShort);
    }
    if chars > MAX_LENGTH {
        return Err(PolicyViolation::TooLong);
    }
    if password.trim().eq_ignore_ascii_case(email.trim()) {
        return Err(PolicyViolation::SameAsEmail);
    }
    Ok(())
}

/// Whether a stored hash uses older parameters and should be replaced after the next
/// successful verification.
pub fn needs_rehash(phc: &str) -> bool {
    !phc.starts_with(CURRENT_PREFIX)
}

fn hash_blocking(password: &[u8]) -> Result<String> {
    let salt = random_bytes::<16>()?;
    let hash = argon2()?
        .hash_password_with_salt(password, &salt)
        .map_err(|e| anyhow!("password hashing failed: {e}"))?;
    Ok(hash.to_string())
}

fn verify_blocking(password: &[u8], phc: &str) -> bool {
    match argon2() {
        Ok(a) => a.verify_password(password, phc).is_ok(),
        Err(_) => false,
    }
}

/// Who a hash is computed for. Each lane has its own permits and wait queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Anonymous `POST /auth/login`.
    Login,
    /// Anonymous `POST /auth/recovery`.
    Recovery,
    /// Work for a signed-in person or a setup session: password changes, setup
    /// completion, upgrading an old hash after a successful sign-in.
    Authenticated,
}

/// Permits and queue length of one lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneLimits {
    /// Hashes that may run at once.
    pub permits: usize,
    /// Requests that may wait for a permit; more are refused at once.
    pub max_waiters: usize,
}

/// The hasher's lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HashLimits {
    /// Anonymous sign-in.
    pub login: LaneLimits,
    /// Recovery sign-in.
    pub recovery: LaneLimits,
    /// Signed-in and setup work.
    pub authenticated: LaneLimits,
    /// Longest wait for a permit before giving up.
    pub max_wait: Duration,
}

impl Default for HashLimits {
    fn default() -> Self {
        Self {
            login: LaneLimits {
                permits: 2,
                max_waiters: 8,
            },
            recovery: LaneLimits {
                permits: 1,
                max_waiters: 2,
            },
            authenticated: LaneLimits {
                permits: 1,
                max_waiters: 16,
            },
            max_wait: Duration::from_secs(5),
        }
    }
}

/// Seconds a client is asked to wait when its lane is busy.
pub const BUSY_RETRY_AFTER: i64 = 2;

/// Why hashing did not happen.
#[derive(Debug)]
pub enum HashError {
    /// The lane is full: too many requests are already waiting, or waiting took too
    /// long. Retry later.
    Busy,
    /// Hashing itself failed (a bug or a cancelled task).
    Failed(anyhow::Error),
}

impl std::fmt::Display for HashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("password hashing is busy"),
            Self::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for HashError {}

#[derive(Debug)]
struct LaneState {
    permits: Arc<Semaphore>,
    waiting: AtomicUsize,
    max_waiters: usize,
}

impl LaneState {
    fn new(l: LaneLimits) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(l.permits.max(1))),
            waiting: AtomicUsize::new(0),
            max_waiters: l.max_waiters,
        }
    }
}

/// Decrements a waiter count when dropped (also when the request is cancelled).
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A permit to run one hash in a lane. Released when dropped.
#[derive(Debug)]
pub struct HashPermit(#[allow(dead_code)] OwnedSemaphorePermit);

/// Runs Argon2 on the blocking pool with bounded concurrency per [`Lane`].
#[derive(Debug, Clone)]
pub struct Hasher {
    lanes: Arc<[LaneState; 3]>,
    max_wait: Duration,
    dummy: Arc<str>,
}

impl Hasher {
    /// Creates a hasher with the given lanes, and prepares the dummy hash used to
    /// keep unknown-user sign-ins as slow as real ones.
    ///
    /// # Errors
    ///
    /// Fails if hashing fails.
    pub fn new(limits: HashLimits) -> Result<Self> {
        let dummy_password = Zeroizing::new(random_bytes::<32>()?);
        let dummy = hash_blocking(&*dummy_password)?;
        Ok(Self {
            lanes: Arc::new([
                LaneState::new(limits.login),
                LaneState::new(limits.recovery),
                LaneState::new(limits.authenticated),
            ]),
            max_wait: limits.max_wait,
            dummy: dummy.into(),
        })
    }

    fn lane(&self, lane: Lane) -> &LaneState {
        match lane {
            Lane::Login => &self.lanes[0],
            Lane::Recovery => &self.lanes[1],
            Lane::Authenticated => &self.lanes[2],
        }
    }

    /// Takes a permit in `lane`, waiting in its bounded queue if necessary.
    ///
    /// # Errors
    ///
    /// [`HashError::Busy`] if the queue is full or the wait exceeds the limit.
    pub async fn reserve(&self, lane: Lane) -> Result<HashPermit, HashError> {
        let l = self.lane(lane);
        if let Ok(p) = l.permits.clone().try_acquire_owned() {
            return Ok(HashPermit(p));
        }
        let before = l.waiting.fetch_add(1, Ordering::SeqCst);
        let _waiting = Waiting(&l.waiting);
        if before >= l.max_waiters {
            return Err(HashError::Busy);
        }
        match tokio::time::timeout(self.max_wait, l.permits.clone().acquire_owned()).await {
            Ok(Ok(p)) => Ok(HashPermit(p)),
            Ok(Err(_)) | Err(_) => Err(HashError::Busy),
        }
    }

    /// Hashes a new password.
    ///
    /// # Errors
    ///
    /// [`HashError::Busy`] if the lane is full; otherwise fails if hashing fails or
    /// the task is cancelled.
    pub async fn hash(&self, password: Zeroizing<String>, lane: Lane) -> Result<String, HashError> {
        let permit = self.reserve(lane).await?;
        tokio::task::spawn_blocking(move || {
            let out = hash_blocking(password.as_bytes());
            drop(permit);
            out
        })
        .await
        .context("hashing task failed")
        .and_then(|r| r)
        .map_err(HashError::Failed)
    }

    /// Verifies `password` against `phc`, or against a dummy hash when `phc` is
    /// `None` (unknown account), so both cases cost the same. Returns `false` for the
    /// dummy.
    ///
    /// # Errors
    ///
    /// [`HashError::Busy`] if the lane is full; otherwise fails only if the task is
    /// cancelled.
    pub async fn verify(
        &self,
        password: Zeroizing<String>,
        phc: Option<String>,
        lane: Lane,
    ) -> Result<bool, HashError> {
        let permit = self.reserve(lane).await?;
        let dummy = self.dummy.clone();
        tokio::task::spawn_blocking(move || {
            let ok = if let Some(phc) = phc {
                verify_blocking(password.as_bytes(), &phc)
            } else {
                let _ = verify_blocking(password.as_bytes(), &dummy);
                false
            };
            drop(permit);
            ok
        })
        .await
        .context("verification task failed")
        .map_err(HashError::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy() {
        assert_eq!(
            check_policy("short", "a@b.c"),
            Err(PolicyViolation::TooShort)
        );
        assert_eq!(
            check_policy("            ", "a@b.c"),
            Err(PolicyViolation::Blank)
        );
        assert_eq!(
            check_policy(&"x".repeat(257), "a@b.c"),
            Err(PolicyViolation::TooLong)
        );
        assert_eq!(
            check_policy("Dana@Example.com", "dana@example.com"),
            Err(PolicyViolation::SameAsEmail)
        );
        // Twelve characters, counted as characters not bytes.
        assert!(check_policy("äöüäöüäöüäöü", "a@b.c").is_ok());
        assert!(check_policy("correct horse battery", "a@b.c").is_ok());
    }

    #[test]
    fn hash_has_expected_parameters_and_verifies() {
        let phc = hash_blocking(b"correct horse battery").unwrap();
        assert!(phc.starts_with(CURRENT_PREFIX), "{phc}");
        assert!(!needs_rehash(&phc));
        assert!(needs_rehash("$argon2id$v=19$m=4096,t=3,p=1$abc$def"));
        assert!(verify_blocking(b"correct horse battery", &phc));
        assert!(!verify_blocking(b"wrong horse battery", &phc));
        assert!(!verify_blocking(b"x", "not a phc string"));
    }
}
