//! The first-time setup code.
//!
//! While no administrator exists, the server prints a 12-character code to its log.
//! Whoever can read the server log can claim the server; nobody else can. The code:
//!
//! - uses 32 unambiguous characters (`A–Z` without `I` and `O`, `2–9`): 60 bits;
//! - is shown as `XXXX-XXXX-XXXX`; input ignores case, spaces and dashes;
//! - is stored only as an HMAC-SHA256 keyed with a subkey of the master key, so a
//!   copy of the database alone cannot be used to guess it offline;
//! - is replaced by a new one (printed again) after 5 wrong attempts, and at every
//!   start of the server while setup is incomplete (only the hash is kept, so an old
//!   code cannot be printed again);
//! - stops working when setup completes (the hash is deleted).
//!
//! Printing it is the one deliberate place where a secret-like value is logged.

use std::sync::Arc;

use anyhow::Result;
use zeroize::Zeroizing;

use crate::crypto::random_bytes;

/// Characters a setup code is made of.
pub const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Code length, without dashes.
pub const LENGTH: usize = 12;

/// Wrong attempts before the code is replaced.
pub const MAX_FAILURES: u32 = 5;

/// Generates a new code, formatted `XXXX-XXXX-XXXX`.
///
/// # Errors
///
/// Fails if the random number generator fails.
pub fn generate() -> Result<Zeroizing<String>> {
    let bytes = Zeroizing::new(random_bytes::<LENGTH>()?);
    let mut out = Zeroizing::new(String::with_capacity(LENGTH + 2));
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        // 256 is a multiple of 32, so `b % 32` is unbiased.
        out.push(char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]));
    }
    Ok(out)
}

/// Normalises user input: drops spaces and dashes, uppercases. Returns `None` unless
/// the result is exactly [`LENGTH`] characters from [`ALPHABET`].
pub fn normalize(input: &str) -> Option<Zeroizing<String>> {
    let s: Zeroizing<String> = Zeroizing::new(
        input
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect(),
    );
    (s.len() == LENGTH && s.bytes().all(|b| ALPHABET.contains(&b))).then_some(s)
}

/// Receives each newly generated setup code. The default writes it to the log.
pub type SetupCodeSink = Arc<dyn Fn(&str) + Send + Sync>;

/// The default sink: one `WARN` log line containing "Setup Code", so
/// `docker compose logs wemailit | grep "Setup Code"` finds it even with
/// `WEMAILIT_LOG=warn`.
pub fn log_sink() -> SetupCodeSink {
    Arc::new(|code: &str| {
        tracing::warn!(
            "Setup Code: {code} -- enter it on the setup page to set up this server. It stops working when setup is finished."
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_normalise() {
        let code = generate().unwrap();
        assert_eq!(code.len(), 14);
        assert_eq!(code.matches('-').count(), 2);
        let n = normalize(&code).unwrap();
        assert_eq!(n.len(), 12);
        assert_eq!(
            *normalize(&code.to_lowercase().replace('-', " ")).unwrap(),
            *n
        );
        assert!(normalize("ABCD-EFGH-JKL").is_none());
        assert!(
            normalize("ABCD-EFGH-JKLO").is_none(),
            "O is not in the alphabet"
        );
        assert!(normalize("").is_none());
        assert_ne!(*generate().unwrap(), *code);
    }
}
