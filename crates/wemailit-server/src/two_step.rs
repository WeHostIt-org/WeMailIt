//! Two-step verification: authenticator codes (TOTP), recovery codes, who must
//! use it, and the server command that resets it.
//!
//! # Codes
//!
//! RFC 6238 TOTP with HMAC-SHA-1, 6 digits and 30-second steps (what every
//! authenticator app supports). The secret is 160 random bits, shown once as
//! base32 and as an `otpauth://` URI, and stored sealed with the master key
//! (AES-256-GCM, associated data naming the person:
//! `two_step/totp/user:<public id>`, or `two_step/totp_pending/...` before it is
//! confirmed), so a copied row does not open for another person.
//!
//! A code is accepted for the current step and one step either side (clock
//! drift). Every candidate is compared in constant time and all three are always
//! computed. The step of the last accepted code is stored; a code is accepted
//! only for a strictly later step, so a code cannot be used twice (not even by a
//! concurrent request: the step is advanced with a compare-and-set).
//!
//! # Recovery codes
//!
//! Ten per person, each 10 Crockford base32 characters (50 random bits), shown
//! once as `XXXXX-XXXXX`. Only HMAC-SHA-256 hashes are stored, keyed with a random
//! 256-bit key kept sealed in `encrypted_secrets` ([`RECOVERY_CODE_KEY`]) and bound
//! to the person's public id. A fast keyed hash is enough: 50 random bits cannot
//! be guessed online (the account lock allows a handful of tries), and without
//! the key a stolen database gives no offline guessing at all. The key survives
//! master key rotation (it is re-sealed like every stored secret). A code is used
//! up by deleting its row in one statement, so it works exactly once.

use std::fmt::Write as _;

use anyhow::{anyhow, Context, Result};
use ring::hmac;
use wemailit_sql::Conn as Connection;
use zeroize::Zeroizing;

use crate::crypto::{ct_eq, random_bytes, Keyring};
use crate::settings::TwoStepPolicy;
use crate::store::{self, RequiredFor, Role, TwoStepSettings, User};

/// Seconds per time step.
pub const PERIOD: i64 = 30;
/// Digits per code.
pub const DIGITS: u32 = 6;
/// Bytes of an authenticator secret (160 bits, as RFC 4226 recommends).
pub const SECRET_BYTES: usize = 20;
/// Recovery codes per person.
pub const RECOVERY_CODES: usize = 10;
/// "Few left": this many recovery codes or fewer.
pub const FEW_RECOVERY_CODES_LEFT: i64 = 3;
/// The name shown in authenticator apps.
pub const ISSUER: &str = "WeMailIt";
/// Slot of the recovery code hashing key in `encrypted_secrets`.
pub const RECOVERY_CODE_KEY: &str = "two_step/recovery_code_key";
/// How long a pending sign-in waits for the code: the password step is
/// remembered this long.
pub const PENDING_CODE_SECONDS: i64 = 5 * 60;
/// How long a pending sign-in waits while two-step verification is being set up
/// (scanning a QR code takes longer than typing a code).
pub const PENDING_SET_UP_SECONDS: i64 = 15 * 60;
/// How long an unconfirmed authenticator secret started from Account Security
/// stays usable.
pub const ACCOUNT_SET_UP_SECONDS: i64 = 15 * 60;
/// How long a "Confirm It Is You" proof lasts, and how long signing in counts
/// as one: a working day.
pub const CONFIRM_SECONDS: i64 = 8 * 3600;
/// How long a code typed into "Confirm It Is You" lets the person change their
/// own authenticator app and recovery codes.
pub const CODE_CONFIRM_SECONDS: i64 = 5 * 60;
/// How long a browser stays trusted.
pub const TRUSTED_BROWSER_SECONDS: i64 = 30 * 24 * 3600;

/// Sealing slot of a person's confirmed authenticator secret.
pub fn secret_slot(user_public_id: &str) -> String {
    format!("two_step/totp/user:{user_public_id}")
}

/// Sealing slot of a person's unconfirmed authenticator secret.
pub fn pending_secret_slot(user_public_id: &str) -> String {
    format!("two_step/totp_pending/user:{user_public_id}")
}

/// The slot of one sealed authenticator secret row.
pub fn slot_for(user_public_id: &str, kind: store::TwoStepSecretKind) -> String {
    match kind {
        store::TwoStepSecretKind::Confirmed => secret_slot(user_public_id),
        store::TwoStepSecretKind::Unconfirmed => pending_secret_slot(user_public_id),
    }
}

// ---------------------------------------------------------------------------
// TOTP
// ---------------------------------------------------------------------------

/// The HOTP value (RFC 4226) of `secret` at `counter`.
fn hotp(secret: &[u8], counter: u64) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &counter.to_be_bytes());
    let mac = tag.as_ref();
    let offset = usize::from(mac[mac.len() - 1] & 0x0f);
    let bin = (u32::from(mac[offset] & 0x7f) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    bin % 10u32.pow(DIGITS)
}

/// The time step at `now`.
pub fn step_at(now: i64) -> i64 {
    now.div_euclid(PERIOD)
}

/// The code for `secret` at time step `step`, as 6 digits.
pub fn code_at(secret: &[u8], step: i64) -> String {
    let counter = u64::try_from(step).unwrap_or(0);
    format!("{:06}", hotp(secret, counter))
}

/// A code as typed: digits only (spaces and dashes ignored). `None` if it is not
/// exactly six digits.
pub fn normalize_code(typed: &str) -> Option<Zeroizing<String>> {
    let digits: Zeroizing<String> = Zeroizing::new(
        typed
            .chars()
            .filter(|c| !matches!(c, ' ' | '-' | '\u{a0}'))
            .collect(),
    );
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit())).then_some(digits)
}

/// The outcome of checking a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCheck {
    /// Right, for this time step (later than the last accepted one).
    Accepted(i64),
    /// Right, but for a step that was already used.
    AlreadyUsed,
    /// Wrong (or malformed).
    Wrong,
}

/// Checks `typed` against `secret` at `now`, allowing one step of clock drift
/// either way, and refusing steps up to `last_step`. All three candidates are
/// computed and compared in constant time.
pub fn check_code(secret: &[u8], typed: &str, now: i64, last_step: i64) -> CodeCheck {
    let Some(code) = normalize_code(typed) else {
        return CodeCheck::Wrong;
    };
    let current = step_at(now);
    let mut matched: Option<i64> = None;
    for step in [current - 1, current, current + 1] {
        let expected = Zeroizing::new(code_at(secret, step));
        if ct_eq(expected.as_bytes(), code.as_bytes()) && step >= 0 {
            // Prefer the latest matching step (the three codes differ except by
            // a one-in-a-million chance).
            matched = Some(step);
        }
    }
    match matched {
        Some(step) if step > last_step => CodeCheck::Accepted(step),
        Some(_) => CodeCheck::AlreadyUsed,
        None => CodeCheck::Wrong,
    }
}

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// RFC 4648 base32 without padding (the setup key format).
pub fn base32(bytes: &[u8]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(bytes.len().div_ceil(5) * 8));
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[((buffer >> bits) & 31) as usize]));
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(char::from(BASE32[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The `otpauth://` URI an authenticator app reads from the QR code.
pub fn otpauth_uri(setup_key: &str, account: &str) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "otpauth://totp/{issuer}:{account}?secret={setup_key}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={PERIOD}",
        issuer = percent_encode(ISSUER),
        account = percent_encode(account),
    ))
}

/// A new authenticator secret.
///
/// # Errors
///
/// Random number generator failure.
pub fn new_secret() -> Result<Zeroizing<[u8; SECRET_BYTES]>> {
    Ok(Zeroizing::new(random_bytes::<SECRET_BYTES>()?))
}

// ---------------------------------------------------------------------------
// Recovery codes
// ---------------------------------------------------------------------------

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// New recovery codes, formatted `XXXXX-XXXXX`.
///
/// # Errors
///
/// Random number generator failure.
pub fn new_recovery_codes() -> Result<Vec<Zeroizing<String>>> {
    (0..RECOVERY_CODES)
        .map(|_| {
            let raw = Zeroizing::new(random_bytes::<10>()?);
            let mut code = Zeroizing::new(String::with_capacity(11));
            for (i, b) in raw.iter().enumerate() {
                if i == 5 {
                    code.push('-');
                }
                // 256 is a multiple of 32: the low five bits are uniform.
                code.push(char::from(CROCKFORD[usize::from(b & 31)]));
            }
            Ok(code)
        })
        .collect()
}

/// A recovery code as typed, normalised: upper case, spaces and dashes removed,
/// the Crockford look-alikes `O`, `I` and `L` read as `0`, `1` and `1`. `None` if
/// it is not 10 Crockford characters.
pub fn normalize_recovery_code(typed: &str) -> Option<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::with_capacity(10));
    for c in typed.chars() {
        let c = match c.to_ascii_uppercase() {
            ' ' | '-' | '\u{a0}' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !CROCKFORD.contains(&(c as u8)) || out.len() >= 10 {
            return None;
        }
        out.push(c);
    }
    (out.len() == 10).then_some(out)
}

/// The stored hash of a normalised recovery code of the person `user_public_id`.
pub fn recovery_code_hash(key: &[u8; 32], user_public_id: &str, normalized: &str) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"wemailit-recovery-code-v1\0");
    ctx.update(user_public_id.as_bytes());
    ctx.update(&[0]);
    ctx.update(normalized.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.sign().as_ref());
    out
}

/// The recovery code hashing key: loaded, or created (inside the caller's
/// transaction) the first time.
///
/// # Errors
///
/// Database, random number generator or decryption failures.
pub fn recovery_code_key(
    conn: &Connection,
    keys: &Keyring,
    now: i64,
) -> Result<Zeroizing<[u8; 32]>> {
    if let Some(sealed) = store::get_secret(conn, RECOVERY_CODE_KEY)? {
        let plain = keys.open(RECOVERY_CODE_KEY, &sealed)?;
        let key: [u8; 32] = plain
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("the recovery code key has the wrong length"))?;
        return Ok(Zeroizing::new(key));
    }
    let key = Zeroizing::new(random_bytes::<32>()?);
    store::put_secret(
        conn,
        RECOVERY_CODE_KEY,
        &keys.seal(RECOVERY_CODE_KEY, key.as_slice())?,
        now,
    )?;
    Ok(key)
}

/// Makes new recovery codes for `user` and replaces the stored ones (inside the
/// caller's transaction). Returns the codes to show once.
///
/// # Errors
///
/// Database, crypto or random number generator failures.
pub fn replace_recovery_codes(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    now: i64,
) -> Result<Vec<Zeroizing<String>>> {
    let key = recovery_code_key(conn, keys, now)?;
    let codes = new_recovery_codes()?;
    let hashes: Vec<[u8; 32]> = codes
        .iter()
        .map(|c| {
            let normalized = normalize_recovery_code(c)
                .ok_or_else(|| anyhow!("a generated recovery code did not normalise"))?;
            Ok(recovery_code_hash(&key, &user.public_id, &normalized))
        })
        .collect::<Result<_>>()?;
    store::replace_recovery_codes(conn, user.id, &hashes, now)?;
    Ok(codes)
}

// ---------------------------------------------------------------------------
// Who is asked, and who must use it
// ---------------------------------------------------------------------------

/// How the first step of a sign-in was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstStep {
    /// WeMailIt password (Local Accounts).
    Local,
    /// Administrator recovery sign-in (WeMailIt password).
    Recovery,
    /// Mailbox password (Mailbox Login).
    Mailbox,
    /// Single sign-on.
    SingleSignOn,
}

impl FirstStep {
    /// From a session method (see [`store::SESSION_METHOD_LOCAL`]). Unknown
    /// methods count as single sign-on: the strictest reading.
    pub fn of_method(method: &str) -> Self {
        match method {
            store::SESSION_METHOD_LOCAL => Self::Local,
            store::SESSION_METHOD_RECOVERY => Self::Recovery,
            store::SESSION_METHOD_MAILBOX => Self::Mailbox,
            _ => Self::SingleSignOn,
        }
    }
}

/// Whether the second step is asked after this first step at all (for people
/// who have two-step verification on, or must set it up). Always after a
/// WeMailIt password; after Mailbox Login as the administrator chose. Never after single sign-on: the provider asks its own second step.
pub fn asks_after(settings: &TwoStepSettings, first: FirstStep) -> bool {
    match first {
        FirstStep::Local | FirstStep::Recovery => true,
        FirstStep::Mailbox => settings.ask_after_mailbox_login,
        FirstStep::SingleSignOn => false,
    }
}

/// Why the policy requires two-step verification for a person signing in with
/// `first`, or `None` if it does not. Administrators always sign in with a
/// WeMailIt password.
pub fn required_by_policy(
    policy: TwoStepPolicy,
    settings: &TwoStepSettings,
    role: Role,
    first: FirstStep,
) -> Option<RequiredFor> {
    if !asks_after(settings, first) {
        return None;
    }
    match (policy, role) {
        (TwoStepPolicy::Optional, _) | (TwoStepPolicy::AdministratorsOnly, Role::User) => None,
        (TwoStepPolicy::AdministratorsOnly, Role::Administrator) => {
            Some(RequiredFor::Administrators)
        }
        (TwoStepPolicy::Everyone, _) => Some(RequiredFor::Everyone),
    }
}

/// Until when a sign-in done at `now` counts as "Confirm It Is You" (0: it does
/// not). It counts when it proved at least what the dialog would ask
/// (`confirm_kind` in [`crate::api::account`]): not a recovery sign-in, not a
/// code skipped on a trusted browser or after Mailbox Login, and not a mailbox
/// password of someone who also has a WeMailIt password. A single sign-on
/// counts from when the provider says the person signed in there
/// (`provider_auth_at`), so an old session at the provider does not count.
#[allow(clippy::match_same_arms)] // one line for each way to sign in
pub fn sign_in_confirms_until(
    first: FirstStep,
    second: store::SecondStep,
    two_step_enabled: bool,
    has_password: bool,
    provider_auth_at: Option<i64>,
    now: i64,
) -> i64 {
    use store::SecondStep as S;
    let from = match (first, second) {
        (FirstStep::Recovery, _) | (_, S::TrustedBrowser) => None,
        (_, S::Code | S::RecoveryCode | S::Passkey | S::SecurityKey) => Some(now),
        (FirstStep::SingleSignOn, S::None) => provider_auth_at.map(|at| at.min(now)),
        (_, S::None) if two_step_enabled => None,
        (FirstStep::Local, S::None) => Some(now),
        (FirstStep::Mailbox, S::None) => (!has_password).then_some(now),
    };
    from.map(|at| at + CONFIRM_SECONDS)
        .filter(|until| *until > now)
        .unwrap_or(0)
}

/// How a person normally signs in: with a WeMailIt password if they have one,
/// else as the person was created.
pub fn usual_first_step(has_password: bool, origin: Option<&str>) -> FirstStep {
    if has_password {
        FirstStep::Local
    } else if origin == Some(store::ORIGIN_MAILBOX_LOGIN) {
        FirstStep::Mailbox
    } else {
        FirstStep::SingleSignOn
    }
}

/// What a sign-in whose first step succeeded needs next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Open the session now; the second step recorded is this.
    Session(store::SecondStep),
    /// Ask for a code.
    Code,
    /// Two-step verification must be set up first.
    SetUp(RequiredFor),
    /// The first step was a passkey, which is both steps (passkeys.html, D7),
    /// but two-step verification is off and must be on: it is turned on now
    /// and the recovery codes are shown before the session opens (D9).
    SaveCodes,
}

/// [`plan`] when the person may have keys (design/mockups/passkeys.html, D9):
/// `usable_key` is whether they have a key usable as the second step now.
/// While two-step verification is off and must be on, a person with a usable
/// key is asked for that key (stage `code`; it then turns two-step on and
/// shows recovery codes) instead of setting up an app, so merely holding the
/// password never lets someone enrol their own app over a person's keys.
pub fn plan_with_keys(
    policy: TwoStepPolicy,
    settings: &TwoStepSettings,
    user: &User,
    first: FirstStep,
    trusted_browser: bool,
    usable_key: bool,
) -> Plan {
    match plan(policy, settings, user, first, trusted_browser) {
        Plan::SetUp(_) if usable_key => Plan::Code,
        other => other,
    }
}

/// [`Plan`] after a passkey sign-in (D7, D9): the session opens at once
/// (second step `passkey`), unless two-step verification is off and the
/// policy (or the person's own set-up flag) requires it: then
/// [`Plan::SaveCodes`]. A passkey signs in only as a WeMailIt password would,
/// so the policy is read as for [`FirstStep::Local`].
pub fn plan_after_passkey(policy: TwoStepPolicy, settings: &TwoStepSettings, user: &User) -> Plan {
    if user.two_step_enabled {
        return Plan::Session(store::SecondStep::Passkey);
    }
    if required_by_policy(policy, settings, user.role, FirstStep::Local).is_some()
        || user.two_step_setup_required
    {
        Plan::SaveCodes
    } else {
        Plan::Session(store::SecondStep::Passkey)
    }
}

/// Decides [`Plan`]. `trusted_browser` is whether the request carries a live
/// trusted-browser cookie of this person; it is honoured only for a standard
/// sign-in while the administrator allows trusted browsers.
pub fn plan(
    policy: TwoStepPolicy,
    settings: &TwoStepSettings,
    user: &User,
    first: FirstStep,
    trusted_browser: bool,
) -> Plan {
    if !asks_after(settings, first) {
        return Plan::Session(store::SecondStep::None);
    }
    if user.two_step_enabled {
        if trusted_browser && first != FirstStep::Recovery && settings.allow_trusted_browsers {
            return Plan::Session(store::SecondStep::TrustedBrowser);
        }
        return Plan::Code;
    }
    match required_by_policy(policy, settings, user.role, first) {
        Some(why) => Plan::SetUp(why),
        None if user.two_step_setup_required => Plan::SetUp(RequiredFor::You),
        None => Plan::Session(store::SecondStep::None),
    }
}

// ---------------------------------------------------------------------------
// Browser labels
// ---------------------------------------------------------------------------

/// A short Title Case description of a browser from its `User-Agent`, such as
/// "Firefox On Linux". Only for the person's own lists; never trusted.
pub fn browser_label(user_agent: Option<&str>) -> String {
    let ua = user_agent.unwrap_or_default();
    let browser = if ua.contains("Edg/") || ua.contains("Edge/") {
        "Edge"
    } else if ua.contains("OPR/") || ua.contains("Opera") {
        "Opera"
    } else if ua.contains("Firefox/") || ua.contains("FxiOS/") {
        "Firefox"
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") || ua.contains("Chromium/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    let system = if ua.contains("Android") {
        Some("Android")
    } else if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("iPod") {
        Some("iOS")
    } else if ua.contains("Windows") {
        Some("Windows")
    } else if ua.contains("CrOS") {
        Some("ChromeOS")
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        Some("macOS")
    } else if ua.contains("Linux") {
        Some("Linux")
    } else {
        None
    };
    match system {
        Some(os) => format!("{browser} On {os}"),
        None => browser.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// `wemailit-server reset-two-step`
// ---------------------------------------------------------------------------

/// What the reset command did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetReport {
    /// The person's email address.
    pub email: String,
    /// Two-step verification was on.
    pub was_enabled: bool,
}

/// `wemailit-server reset-two-step <email>`: for someone who lost both the
/// authenticator app and the recovery codes (typically the only administrator).
/// Turns two-step verification off for that person, ends their sessions and
/// pending sign-ins, forgets their trusted browsers, and records it in the audit
/// log (actor `server command`). It does not decide whether the person must set
/// it up again: the policy does, at their next sign-in.
///
/// It works on the database directly, so it can run while the server is running
/// (for example with `docker compose exec`): one transaction takes the server's
/// write lock (see [`store::write_tx`], waiting up to the connection's lock
/// timeout for the server's), and the server reads sessions and two-step state
/// from the database on every request, so the change applies at once. It needs no
/// master key (it only deletes). It runs on a thread of its own, so it may be
/// called from anywhere.
///
/// # Errors
///
/// No server schema, a schema of another version, no such person, or database
/// errors.
pub fn reset_from_command(
    database: &wemailit_sql::PgConfig,
    email: &str,
    reason: Option<&str>,
    now: i64,
) -> Result<ResetReport> {
    let normalized = crate::settings::normalize_email(email)
        .ok_or_else(|| anyhow!("{email:?} is not a valid email address"))?;
    std::thread::scope(|s| {
        match s
            .spawn(|| reset_in_database(database, &normalized, reason, now))
            .join()
        {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

fn reset_in_database(
    database: &wemailit_sql::PgConfig,
    normalized: &str,
    reason: Option<&str>,
    now: i64,
) -> Result<ResetReport> {
    let conn = store::open_existing(database)?;
    let tx = store::write_tx(&conn).context("the database is busy; try again")?;
    anyhow::ensure!(
        store::setup_completed(&tx)?,
        "this server has not been set up yet"
    );
    let Some((user, _)) = store::user_with_password(&tx, normalized)? else {
        anyhow::bail!("there is no person with the email address {normalized}");
    };
    let was_enabled = store::delete_two_step(&tx, user.id)?;
    // D20: the reset also removes every passkey and security key (marked,
    // kept) and clears the stored "on" fact (`delete_two_step`).
    let keys_removed = store::passkeys::mark_all_removed(
        &tx,
        user.id,
        false,
        "server command",
        "two_step_reset",
        now,
    )?
    .len();
    store::delete_user_sessions(&tx, user.id)?;
    store::set_two_step_reset(&tx, user.id, "server command", now)?;
    let reason = reason
        .map(|r| crate::api::auth::audit_target(r.trim()))
        .filter(|r| !r.is_empty());
    store::audit(
        &tx,
        &store::NewAudit {
            actor_user_id: None,
            actor: "server command",
            action: "two_step.reset",
            client_ip: None,
            details: serde_json::json!({
                "target": user.email,
                "wasEnabled": was_enabled,
                "reason": reason,
                "sessionsEnded": true,
                "trustedBrowsersForgotten": true,
                "passkeysRemoved": keys_removed,
            }),
        },
        now,
    )?;
    tx.commit()?;
    Ok(ResetReport {
        email: user.email,
        was_enabled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 appendix B, SHA-1 (8-digit values; the last 6 digits are the
    /// 6-digit codes).
    #[test]
    fn rfc_6238_test_vectors() {
        let secret = b"12345678901234567890";
        for (time, eight) in [
            (59_i64, "94287082"),
            (1_111_111_109, "07081804"),
            (1_111_111_111, "14050471"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
            (20_000_000_000, "65353130"),
        ] {
            assert_eq!(code_at(secret, step_at(time)), eight[2..], "at {time}");
        }
    }

    #[test]
    fn rfc_4648_base32() {
        assert_eq!(*base32(b""), "");
        assert_eq!(*base32(b"f"), "MY");
        assert_eq!(*base32(b"fo"), "MZXQ");
        assert_eq!(*base32(b"foo"), "MZXW6");
        assert_eq!(*base32(b"foob"), "MZXW6YQ");
        assert_eq!(*base32(b"fooba"), "MZXW6YTB");
        assert_eq!(*base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(&[0u8; SECRET_BYTES]).len(), 32);
    }

    #[test]
    fn codes_allow_one_step_of_drift_and_no_replay() {
        let secret = b"12345678901234567890";
        let now = 1_800_000_000;
        let s = step_at(now);
        for d in [-1, 0, 1] {
            assert_eq!(
                check_code(secret, &code_at(secret, s + d), now, 0),
                CodeCheck::Accepted(s + d)
            );
        }
        for d in [-3, -2, 2, 3] {
            assert_eq!(
                check_code(secret, &code_at(secret, s + d), now, 0),
                CodeCheck::Wrong
            );
        }
        // Used steps are refused, later ones still accepted.
        assert_eq!(
            check_code(secret, &code_at(secret, s), now, s),
            CodeCheck::AlreadyUsed
        );
        assert_eq!(
            check_code(secret, &code_at(secret, s - 1), now, s),
            CodeCheck::AlreadyUsed
        );
        assert_eq!(
            check_code(secret, &code_at(secret, s + 1), now, s),
            CodeCheck::Accepted(s + 1)
        );
        // Spaces are fine, anything else is wrong.
        let c = code_at(secret, s);
        assert_eq!(
            check_code(secret, &format!("{} {}", &c[..3], &c[3..]), now, 0),
            CodeCheck::Accepted(s)
        );
        for bad in ["", "12345", "1234567", "abcdef", "12345\u{0663}"] {
            assert_eq!(check_code(secret, bad, now, 0), CodeCheck::Wrong, "{bad}");
        }
    }

    #[test]
    fn otpauth_uri_is_encoded() {
        let uri = otpauth_uri("ABC", "dana+x@example.com");
        assert_eq!(
            *uri,
            "otpauth://totp/WeMailIt:dana%2Bx%40example.com?secret=ABC&issuer=WeMailIt&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn recovery_codes_have_50_bits_and_normalise() {
        let codes = new_recovery_codes().unwrap();
        assert_eq!(codes.len(), RECOVERY_CODES);
        let distinct: std::collections::BTreeSet<&str> = codes.iter().map(|c| c.as_str()).collect();
        assert_eq!(distinct.len(), RECOVERY_CODES);
        for c in &codes {
            assert_eq!(c.len(), 11);
            assert_eq!(&c[5..6], "-");
            let n = normalize_recovery_code(c).unwrap();
            assert_eq!(n.len(), 10);
            assert_eq!(*n, c.replace('-', ""));
            // Typed in lower case with spaces.
            assert_eq!(
                normalize_recovery_code(&c.to_lowercase().replace('-', " ")).unwrap(),
                n
            );
        }
        assert_eq!(
            *normalize_recovery_code("o1l1i-abcde").unwrap(),
            "01111ABCDE"
        );
        for bad in ["", "ABCDE", "ABCDE-ABCDE-A", "ABCDU-ABCDE", "ÄBCDE-ABCDE"] {
            assert!(normalize_recovery_code(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn recovery_code_hashes_are_keyed_and_bound_to_the_person() {
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        let a = recovery_code_hash(&k1, "p1", "0123456789");
        assert_eq!(a, recovery_code_hash(&k1, "p1", "0123456789"));
        assert_ne!(a, recovery_code_hash(&k2, "p1", "0123456789"));
        assert_ne!(a, recovery_code_hash(&k1, "p2", "0123456789"));
    }

    fn user(role: Role, enabled: bool, flag: bool) -> User {
        User {
            id: 1,
            public_id: "p".into(),
            email: "a@example.com".into(),
            name: "A".into(),
            role,
            disabled: false,
            two_step_setup_required: flag,
            two_step_enabled: enabled,
            provisional: false,
            sso_admin_provider: None,
        }
    }

    const DEFAULTS: TwoStepSettings = TwoStepSettings {
        ask_after_mailbox_login: true,
        allow_trusted_browsers: true,
    };

    #[test]
    fn policy_decides_who_must_set_it_up() {
        use store::SecondStep;
        use FirstStep::{Local, Mailbox, Recovery, SingleSignOn};
        use TwoStepPolicy::{AdministratorsOnly, Everyone, Optional};
        let admin = user(Role::Administrator, false, false);
        let person = user(Role::User, false, false);
        let none = Plan::Session(SecondStep::None);
        // Administrators only.
        assert_eq!(
            plan(AdministratorsOnly, &DEFAULTS, &admin, Local, false),
            Plan::SetUp(RequiredFor::Administrators)
        );
        assert_eq!(
            plan(AdministratorsOnly, &DEFAULTS, &admin, Recovery, false),
            Plan::SetUp(RequiredFor::Administrators)
        );
        assert_eq!(
            plan(AdministratorsOnly, &DEFAULTS, &person, Local, false),
            none
        );
        // Everyone: after Mailbox Login only when asked then, after SSO only when asked then.
        assert_eq!(
            plan(Everyone, &DEFAULTS, &person, Local, false),
            Plan::SetUp(RequiredFor::Everyone)
        );
        assert_eq!(
            plan(Everyone, &DEFAULTS, &person, Mailbox, false),
            Plan::SetUp(RequiredFor::Everyone)
        );
        assert_eq!(
            plan(Everyone, &DEFAULTS, &person, SingleSignOn, false),
            none
        );
        let no_mailbox = TwoStepSettings {
            ask_after_mailbox_login: false,
            ..DEFAULTS
        };
        assert_eq!(plan(Everyone, &no_mailbox, &person, Mailbox, false), none);
        // Optional: nobody, unless asked for this person in setup.
        assert_eq!(plan(Optional, &DEFAULTS, &admin, Local, false), none);
        assert_eq!(
            plan(
                Optional,
                &DEFAULTS,
                &user(Role::Administrator, false, true),
                Local,
                false
            ),
            Plan::SetUp(RequiredFor::You)
        );
    }

    #[test]
    fn people_with_two_step_on_are_asked_unless_the_browser_is_trusted() {
        use store::SecondStep;
        use FirstStep::{Local, Mailbox, Recovery, SingleSignOn};
        let on = user(Role::User, true, false);
        let p = TwoStepPolicy::Optional;
        assert_eq!(plan(p, &DEFAULTS, &on, Local, false), Plan::Code);
        assert_eq!(plan(p, &DEFAULTS, &on, Mailbox, false), Plan::Code);
        assert_eq!(
            plan(p, &DEFAULTS, &on, SingleSignOn, false),
            Plan::Session(SecondStep::None)
        );
        assert_eq!(
            plan(p, &DEFAULTS, &on, Local, true),
            Plan::Session(SecondStep::TrustedBrowser)
        );
        // Never for the recovery sign-in, never when the administrator turned it off.
        assert_eq!(plan(p, &DEFAULTS, &on, Recovery, true), Plan::Code);
        let off = TwoStepSettings {
            allow_trusted_browsers: false,
            ..DEFAULTS
        };
        assert_eq!(plan(p, &off, &on, Local, true), Plan::Code);
    }

    #[test]
    fn signing_in_confirms_only_as_much_as_it_proved() {
        use store::SecondStep as S;
        use FirstStep::{Local, Mailbox, Recovery, SingleSignOn};
        let now = 1_000_000;
        let full = now + CONFIRM_SECONDS;
        let c = |first, second, on, pw, at| sign_in_confirms_until(first, second, on, pw, at, now);
        assert_eq!(c(Local, S::None, false, true, None), full);
        assert_eq!(c(Local, S::Code, true, true, None), full);
        assert_eq!(c(Local, S::Passkey, true, true, None), full);
        assert_eq!(c(Local, S::TrustedBrowser, true, true, None), 0);
        assert_eq!(c(Recovery, S::None, false, true, None), 0);
        assert_eq!(c(Recovery, S::Code, true, true, None), 0);
        assert_eq!(c(Mailbox, S::None, false, false, None), full);
        assert_eq!(c(Mailbox, S::None, false, true, None), 0);
        assert_eq!(c(Mailbox, S::None, true, false, None), 0);
        // Single sign-on: from the sign-in at the provider, never from ours.
        assert_eq!(c(SingleSignOn, S::None, true, false, None), 0);
        assert_eq!(
            c(SingleSignOn, S::None, false, false, Some(now - 60)),
            full - 60
        );
        assert_eq!(
            c(SingleSignOn, S::None, false, false, Some(now + 999)),
            full
        );
        let old = now - CONFIRM_SECONDS;
        assert_eq!(c(SingleSignOn, S::None, false, false, Some(old)), 0);
    }

    #[test]
    fn browser_labels() {
        let firefox = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";
        let edge = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";
        assert_eq!(browser_label(Some(firefox)), "Firefox On Linux");
        assert_eq!(browser_label(Some(edge)), "Edge On Windows");
        assert_eq!(browser_label(Some(iphone)), "Safari On iOS");
        assert_eq!(browser_label(None), "Browser");
    }
}
