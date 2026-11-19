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
//! # Policy
//!
//! Following NIST SP 800-63B rather than composition rules: at least 12 characters
//! (Unicode scalar values, matching the setup page's hint), at most 256 characters,
//! not only whitespace, and not equal to the account's email address. The strength
//! meter in the UI is advice only; the server enforces exactly these rules.

use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use argon2::{
    password_hash::{PasswordHasher as _, PasswordVerifier as _},
    Algorithm, Argon2, Params, Version,
};
use tokio::sync::Semaphore;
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

/// Runs Argon2 on the blocking pool with bounded concurrency.
#[derive(Debug, Clone)]
pub struct Hasher {
    permits: Arc<Semaphore>,
    dummy: Arc<str>,
}

impl Hasher {
    /// Creates a hasher allowing `concurrency` simultaneous hashes, and prepares the
    /// dummy hash used to keep unknown-user sign-ins as slow as real ones.
    ///
    /// # Errors
    ///
    /// Fails if hashing fails.
    pub fn new(concurrency: usize) -> Result<Self> {
        let dummy_password = Zeroizing::new(random_bytes::<32>()?);
        let dummy = hash_blocking(&*dummy_password)?;
        Ok(Self {
            permits: Arc::new(Semaphore::new(concurrency.max(1))),
            dummy: dummy.into(),
        })
    }

    /// Hashes a new password.
    ///
    /// # Errors
    ///
    /// Fails if hashing fails or the task is cancelled.
    pub async fn hash(&self, password: Zeroizing<String>) -> Result<String> {
        let _permit = self.permits.acquire().await.context("hasher closed")?;
        tokio::task::spawn_blocking(move || hash_blocking(password.as_bytes()))
            .await
            .context("hashing task failed")?
    }

    /// Verifies `password` against `phc`, or against a dummy hash when `phc` is
    /// `None` (unknown account), so both cases cost the same. Returns `false` for the
    /// dummy.
    ///
    /// # Errors
    ///
    /// Fails only if the task is cancelled.
    pub async fn verify(&self, password: Zeroizing<String>, phc: Option<String>) -> Result<bool> {
        let _permit = self.permits.acquire().await.context("hasher closed")?;
        let dummy = self.dummy.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(phc) = phc {
                verify_blocking(password.as_bytes(), &phc)
            } else {
                let _ = verify_blocking(password.as_bytes(), &dummy);
                false
            }
        })
        .await
        .context("verification task failed")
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
