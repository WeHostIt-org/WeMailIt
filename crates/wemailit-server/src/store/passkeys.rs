//! Passkeys and security keys (design/mockups/passkeys.html): tables
//! `passkey_people` and `passkeys`, the administrator's two switches in
//! `two_step_settings`, and the stored "two-step verification is on" fact
//! (`users.two_step_on`, D9). See [`crate::store_pg_schema::PASSKEYS`].
//!
//! Every function that reads, decides and writes is called inside the caller's
//! [`super::write_tx`]. A key is never deleted: Remove marks it (D15) and a
//! counter regression pauses it (D16). Nothing here is secret, but a
//! credential id or a public key is never logged or shown either.

use anyhow::{anyhow, Result};
use wemailit_sql::{params, Conn, OptionalExt, Row};

use crate::webauthn::Algorithm;

/// Most keys a person may have (removed ones do not count; D24).
pub const MAX_KEYS_PER_PERSON: i64 = 10;
/// Longest key name, in characters (D24).
pub const MAX_NAME_CHARS: usize = 64;

/// The root method of a key that signs in (D10): the WeMailIt password.
pub const ROOT_LOCAL_ACCOUNTS: &str = "local_accounts";

/// What the server allows a key to do (D10 to D12), fixed when it is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyUse {
    /// Signs in (and is a second step): rooted in the WeMailIt password.
    SignIn,
    /// Second step only: no sign-in root.
    SecondStep,
}

impl KeyUse {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::SecondStep => "second_step",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "sign_in" => Ok(Self::SignIn),
            "second_step" => Ok(Self::SecondStep),
            other => Err(anyhow!("unknown key use {other:?} in database")),
        }
    }
}

/// The first step of a session or pending sign-in (`sessions.first_step`,
/// D22, B2). Every session has one; it is read only where the passkey marker
/// matters, never instead of the method.
pub mod first_step {
    /// A WeMailIt password (Local Accounts or the recovery sign-in).
    pub const PASSWORD: &str = "password";
    /// A passkey (the session's method stays `local_accounts`, D7).
    pub const PASSKEY: &str = "passkey";
    /// A mailbox password (Mailbox Login).
    pub const MAILBOX_PASSWORD: &str = "mailbox_password";
    /// Single sign-on.
    pub const SINGLE_SIGN_ON: &str = "single_sign_on";

    /// The first step a session method stands for when no passkey was used.
    pub fn of_method(method: &str) -> &'static str {
        match method {
            super::super::SESSION_METHOD_LOCAL | super::super::SESSION_METHOD_RECOVERY => PASSWORD,
            super::super::SESSION_METHOD_MAILBOX => MAILBOX_PASSWORD,
            _ => SINGLE_SIGN_ON,
        }
    }
}

/// One key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the row's columns, independent facts
pub struct Passkey {
    /// Internal id.
    pub id: i64,
    /// Opaque id shown in the API.
    pub public_id: String,
    /// The person.
    pub user_id: i64,
    /// The credential id (never shown or logged).
    pub credential_id: Vec<u8>,
    /// The COSE public key (never shown or logged).
    pub public_key: Vec<u8>,
    /// Signature algorithm.
    pub algorithm: Algorithm,
    /// The relying party id it was made for.
    pub rp_id: String,
    /// `local_accounts` for a sign-in key, `None` for a second-step key (N1).
    pub root_method: Option<String>,
    /// The adding session's method (audit only).
    pub added_by_method: String,
    /// What it may do.
    pub key_use: KeyUse,
    /// The person's name for it.
    pub name: String,
    /// What the browser said about discoverability (display only, never a rule).
    pub discoverable: Option<bool>,
    /// Backup eligible (a synced passkey).
    pub backup_eligible: bool,
    /// Backed up.
    pub backup_state: bool,
    /// The browser's transport hints, comma separated.
    pub transports: String,
    /// The signature counter.
    pub sign_count: i64,
    /// When it was added.
    pub created_at: i64,
    /// When it was last used.
    pub last_used_at: Option<i64>,
    /// `counter` when paused after a counter regression.
    pub paused: Option<String>,
    /// When it was removed (`None`: not removed).
    pub removed_at: Option<i64>,
    /// Who removed it.
    pub removed_by: Option<String>,
    /// Why (an administrator's reason, or the occasion).
    pub removed_reason: Option<String>,
}

impl Passkey {
    /// Not removed and not paused.
    pub fn is_active(&self) -> bool {
        self.removed_at.is_none() && self.paused.is_none()
    }

    /// Usable for this relying party id: active and made for it (D4, D31).
    pub fn usable_for(&self, rp_id: Option<&str>) -> bool {
        self.is_active() && rp_id == Some(self.rp_id.as_str())
    }
}

const COLS: &str = "id, public_id, user_id, credential_id, public_key, algorithm, rp_id, \
     root_method, added_by_method, key_use, name, discoverable, backup_eligible, backup_state, \
     transports, sign_count, created_at, last_used_at, paused, removed_at, removed_by, removed_reason";

type Raw = (
    (i64, String, i64, Vec<u8>, Vec<u8>, String, String),
    (
        Option<String>,
        String,
        String,
        String,
        Option<bool>,
        bool,
        bool,
    ),
    (String, i64, i64, Option<i64>, Option<String>),
    (Option<i64>, Option<String>, Option<String>),
);

fn raw(r: &Row<'_>) -> wemailit_sql::Result<Raw> {
    Ok((
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ),
        (
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
            r.get(12)?,
            r.get(13)?,
        ),
        (r.get(14)?, r.get(15)?, r.get(16)?, r.get(17)?, r.get(18)?),
        (r.get(19)?, r.get(20)?, r.get(21)?),
    ))
}

fn build(t: Raw) -> Result<Passkey> {
    let (
        (id, public_id, user_id, credential_id, public_key, algorithm, rp_id),
        (root_method, added_by_method, key_use, name, discoverable, backup_eligible, backup_state),
        (transports, sign_count, created_at, last_used_at, paused),
        (removed_at, removed_by, removed_reason),
    ) = t;
    Ok(Passkey {
        id,
        public_id,
        user_id,
        credential_id,
        public_key,
        algorithm: Algorithm::parse(&algorithm)
            .ok_or_else(|| anyhow!("unknown key algorithm {algorithm:?} in database"))?,
        rp_id,
        root_method,
        added_by_method,
        key_use: KeyUse::parse(&key_use)?,
        name,
        discoverable,
        backup_eligible,
        backup_state,
        transports,
        sign_count,
        created_at,
        last_used_at,
        paused,
        removed_at,
        removed_by,
        removed_reason,
    })
}

/// The WebAuthn user handle of a person, if they ever had a key.
///
/// # Errors
///
/// Database errors.
pub fn user_handle(conn: &Conn, user_id: i64) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .query_row(
            "SELECT user_handle FROM passkey_people WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// The WebAuthn user handle of a person, made (32 random bytes, never the id
/// or the address) when they have none yet.
///
/// # Errors
///
/// Database or random number generator failures.
pub fn ensure_user_handle(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<u8>> {
    if let Some(h) = user_handle(conn, user_id)? {
        return Ok(h);
    }
    let handle = crate::crypto::random_bytes::<32>()?.to_vec();
    conn.execute(
        "INSERT INTO passkey_people (user_id, user_handle, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO NOTHING",
        params![user_id, handle, now],
    )?;
    user_handle(conn, user_id)?.ok_or_else(|| anyhow!("the user handle was not stored"))
}

/// A key by credential id (removed ones included) and its person's user handle.
///
/// # Errors
///
/// Database errors.
pub fn by_credential_id(conn: &Conn, credential_id: &[u8]) -> Result<Option<(Passkey, Vec<u8>)>> {
    let cols = COLS
        .split(", ")
        .map(|c| format!("k.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ");
    let row = conn
        .query_row(
            &format!(
                "SELECT {cols}, h.user_handle FROM passkeys k
                   JOIN passkey_people h ON h.user_id = k.user_id
                  WHERE k.credential_id = ?1"
            ),
            params![credential_id],
            |r| Ok((raw(r)?, r.get::<Vec<u8>>(22)?)),
        )
        .optional()?;
    row.map(|(t, h)| Ok((build(t)?, h))).transpose()
}

/// A key by internal id.
///
/// # Errors
///
/// Database errors.
pub fn by_id(conn: &Conn, id: i64) -> Result<Option<Passkey>> {
    let row = conn
        .query_row(
            &format!("SELECT {COLS} FROM passkeys WHERE id = ?1"),
            params![id],
            raw,
        )
        .optional()?;
    row.map(build).transpose()
}

/// A person's key by public id (removed ones included).
///
/// # Errors
///
/// Database errors.
pub fn by_public_id(conn: &Conn, user_id: i64, public_id: &str) -> Result<Option<Passkey>> {
    let row = conn
        .query_row(
            &format!("SELECT {COLS} FROM passkeys WHERE user_id = ?1 AND public_id = ?2"),
            params![user_id, public_id],
            raw,
        )
        .optional()?;
    row.map(build).transpose()
}

/// A person's keys that are not removed (paused ones and keys for an old
/// address included), oldest first.
///
/// # Errors
///
/// Database errors.
pub fn of_person(conn: &Conn, user_id: i64) -> Result<Vec<Passkey>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLS} FROM passkeys WHERE user_id = ?1 AND removed_at IS NULL
          ORDER BY created_at, id"
    ))?;
    let rows = stmt
        .query_map(params![user_id], raw)?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter().map(build).collect()
}

/// Whether the person has a key usable as the second step at `rp_id` (any
/// active key made for it; D8, D31).
///
/// # Errors
///
/// Database errors.
pub fn has_usable_key(conn: &Conn, user_id: i64, rp_id: Option<&str>) -> Result<bool> {
    let Some(rp_id) = rp_id else {
        return Ok(false);
    };
    Ok(conn
        .query_row(
            "SELECT 1 FROM passkeys WHERE user_id = ?1 AND rp_id = ?2
                AND removed_at IS NULL AND paused IS NULL LIMIT 1",
            params![user_id, rp_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// How many keys the person has (removed ones do not count).
///
/// # Errors
///
/// Database errors.
pub fn count(conn: &Conn, user_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM passkeys WHERE user_id = ?1 AND removed_at IS NULL",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// A key to store.
#[derive(Debug)]
pub struct NewPasskey<'a> {
    /// Opaque id.
    pub public_id: &'a str,
    /// The person.
    pub user_id: i64,
    /// Credential id.
    pub credential_id: &'a [u8],
    /// COSE public key.
    pub public_key: &'a [u8],
    /// Algorithm.
    pub algorithm: Algorithm,
    /// Relying party id.
    pub rp_id: &'a str,
    /// What it may do (its root follows: `local_accounts` for sign-in keys).
    pub key_use: KeyUse,
    /// The adding session's (or pending sign-in's) method, for the audit.
    pub added_by_method: &'a str,
    /// Name.
    pub name: &'a str,
    /// Discoverable, as the browser said (display only).
    pub discoverable: Option<bool>,
    /// Backup eligible.
    pub backup_eligible: bool,
    /// Backed up.
    pub backup_state: bool,
    /// Transport hints.
    pub transports: &'a str,
    /// AAGUID (stored, never shown).
    pub aaguid: &'a [u8; 16],
    /// Initial signature counter.
    pub sign_count: u32,
}

/// Stores a key. `None` when the credential id is already stored (removed
/// keys included; L6): nothing is written.
///
/// # Errors
///
/// Database errors.
pub fn insert(conn: &Conn, k: &NewPasskey<'_>, now: i64) -> Result<Option<i64>> {
    let root = match k.key_use {
        KeyUse::SignIn => Some(ROOT_LOCAL_ACCOUNTS),
        KeyUse::SecondStep => None,
    };
    Ok(conn
        .query_row(
            "INSERT INTO passkeys (public_id, user_id, credential_id, public_key, algorithm, rp_id,
                                   root_method, added_by_method, key_use, name, discoverable,
                                   backup_eligible, backup_state, transports, aaguid, sign_count,
                                   created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT (credential_id) DO NOTHING
             RETURNING id",
            params![
                k.public_id,
                k.user_id,
                k.credential_id,
                k.public_key,
                k.algorithm.as_str(),
                k.rp_id,
                root,
                k.added_by_method,
                k.key_use.as_str(),
                k.name,
                k.discoverable,
                k.backup_eligible,
                k.backup_state,
                k.transports,
                k.aaguid.as_slice(),
                i64::from(k.sign_count),
                now
            ],
            |r| r.get(0),
        )
        .optional()?)
}

/// Renames a person's key that is not removed. Returns whether it exists.
///
/// # Errors
///
/// Database errors.
pub fn rename(conn: &Conn, user_id: i64, public_id: &str, name: &str) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE passkeys SET name = ?3
          WHERE user_id = ?1 AND public_id = ?2 AND removed_at IS NULL",
        params![user_id, public_id, name],
    )? == 1)
}

/// Marks one key removed (kept, never restored; D15). Returns whether it was
/// not removed yet.
///
/// # Errors
///
/// Database errors.
pub fn mark_removed(conn: &Conn, id: i64, by: &str, reason: &str, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE passkeys SET removed_at = ?2, removed_by = ?3, removed_reason = ?4
          WHERE id = ?1 AND removed_at IS NULL",
        params![id, now, by, reason],
    )? == 1)
}

/// Marks every key of a person removed (`only_second_step`: only their
/// second-step keys). Returns the ids of the keys marked.
///
/// # Errors
///
/// Database errors.
pub fn mark_all_removed(
    conn: &Conn,
    user_id: i64,
    only_second_step: bool,
    by: &str,
    reason: &str,
    now: i64,
) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "UPDATE passkeys SET removed_at = ?2, removed_by = ?3, removed_reason = ?4
          WHERE user_id = ?1 AND removed_at IS NULL
            AND (NOT ?5 OR key_use = 'second_step')
          RETURNING id",
    )?;
    Ok(stmt
        .query_map(params![user_id, now, by, reason, only_second_step], |r| {
            r.get(0)
        })?
        .collect::<wemailit_sql::Result<Vec<i64>>>()?)
}

/// Pauses a key after a counter regression (kept; Remove only; D16).
///
/// # Errors
///
/// Database errors.
pub fn pause_for_counter(conn: &Conn, id: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE passkeys SET paused = 'counter', paused_at = ?2
          WHERE id = ?1 AND paused IS NULL",
        params![id, now],
    )?;
    Ok(())
}

/// Records a verified use: the counter is written only if it is higher than
/// the stored one (`… WHERE sign_count < new`, D16), so two answers from two
/// tabs cannot pause a key falsely. `new_count` `None` is a key without a
/// counter (it stays 0). Returns `false` when the guarded write found a
/// counter at or above `new_count` (another request used a higher one first:
/// a regression).
///
/// # Errors
///
/// Database errors.
pub fn record_use(
    conn: &Conn,
    id: i64,
    new_count: Option<u32>,
    backup_state: bool,
    now: i64,
) -> Result<bool> {
    Ok(match new_count {
        Some(n) => {
            conn.execute(
                "UPDATE passkeys SET sign_count = ?2, backup_state = ?3, last_used_at = ?4
                  WHERE id = ?1 AND sign_count < ?2",
                params![id, i64::from(n), backup_state, now],
            )? == 1
        }
        None => {
            conn.execute(
                "UPDATE passkeys SET backup_state = ?2, last_used_at = ?3
                  WHERE id = ?1 AND sign_count = 0",
                params![id, backup_state, now],
            )? == 1
        }
    })
}

/// Ends every session and pending sign-in where one of `ids` was the first or
/// the second step (D15, D31). Returns how many sessions ended.
///
/// # Errors
///
/// Database errors.
pub fn end_sessions_of(conn: &Conn, ids: &[i64]) -> Result<usize> {
    let mut ended = 0;
    for id in ids {
        conn.execute(
            "DELETE FROM pending_sign_ins WHERE passkey_id = ?1",
            params![id],
        )?;
        ended += conn.execute("DELETE FROM sessions WHERE passkey_id = ?1", params![id])?;
    }
    Ok(ended)
}

/// Forgets every trusted browser of the people who own `ids` (M2 of the
/// security review, D8, D15): a browser trusted after a key that was then
/// removed, replaced or paused must ask for the second step again, as when an
/// authenticator app is replaced. Returns how many were forgotten.
///
/// # Errors
///
/// Database errors.
pub fn forget_trusted_browsers_of(conn: &Conn, ids: &[i64]) -> Result<usize> {
    let mut forgotten = 0;
    for id in ids {
        forgotten += conn.execute(
            "DELETE FROM trusted_browsers
              WHERE user_id = (SELECT user_id FROM passkeys WHERE id = ?1)",
            params![id],
        )?;
    }
    Ok(forgotten)
}

/// Forgets the trusted browsers of every person who has a key that is not
/// removed (every key is a second step, D8; Security Keys As A Second Step
/// turned off). Returns
/// how many were forgotten.
///
/// # Errors
///
/// Database errors.
pub fn forget_trusted_browsers_of_key_holders(conn: &Conn) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM trusted_browsers t
          WHERE EXISTS (SELECT 1 FROM passkeys k
                         WHERE k.user_id = t.user_id AND k.removed_at IS NULL)",
        [],
    )?)
}

/// Ends every session (and pending sign-in) that a passkey opened
/// (`first_step = passkey`; passkey sign-in turned off, D19). Returns how many
/// sessions ended.
///
/// # Errors
///
/// Database errors.
pub fn end_passkey_sign_in_sessions(conn: &Conn) -> Result<usize> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE first_step = 'passkey'",
        [],
    )?;
    Ok(conn.execute("DELETE FROM sessions WHERE first_step = 'passkey'", [])?)
}

/// Ends every session and pending sign-in where a key made for another
/// relying party id than `rp_id` was a step (the server's address changed;
/// D4). Returns how many sessions ended.
///
/// # Errors
///
/// Database errors.
pub fn end_old_address_sessions(conn: &Conn, rp_id: Option<&str>) -> Result<usize> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE passkey_id IN (
             SELECT id FROM passkeys WHERE ?1::text IS NULL OR rp_id <> ?1)",
        params![rp_id],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE passkey_id IN (
             SELECT id FROM passkeys WHERE ?1::text IS NULL OR rp_id <> ?1)",
        params![rp_id],
    )?)
}

/// How many keys (not removed) were made for another relying party id.
///
/// # Errors
///
/// Database errors.
pub fn count_old_address(conn: &Conn, rp_id: Option<&str>) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM passkeys
          WHERE removed_at IS NULL AND (?1::text IS NULL OR rp_id <> ?1)",
        params![rp_id],
        |r| r.get(0),
    )?)
}

/// The administrator's two switches (D19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasskeySettings {
    /// Sign In With A Passkey.
    pub sign_in: bool,
    /// Security Keys As A Second Step.
    pub second_step: bool,
}

/// The two switches.
///
/// # Errors
///
/// Database errors.
pub fn settings(conn: &Conn) -> Result<PasskeySettings> {
    Ok(conn.query_row(
        "SELECT passkey_sign_in, security_keys_second_step FROM two_step_settings WHERE id = 1",
        [],
        |r| {
            Ok(PasskeySettings {
                sign_in: r.get(0)?,
                second_step: r.get(1)?,
            })
        },
    )?)
}

/// Saves the two switches.
///
/// # Errors
///
/// Database errors.
pub fn put_settings(conn: &Conn, s: PasskeySettings, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE two_step_settings SET passkey_sign_in = ?1, security_keys_second_step = ?2,
                updated_at = ?3 WHERE id = 1",
        params![s.sign_in, s.second_step, now],
    )?;
    Ok(())
}

/// The counts the settings card shows (D19, N7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyCounts {
    /// People with at least one key (not removed).
    pub people_with_keys: i64,
    /// Keys (not removed).
    pub keys: i64,
    /// People with two-step on whose only second step is keys (no app).
    pub keys_only: i64,
    /// Of those, people with no recovery codes left.
    pub keys_only_no_codes: i64,
    /// Keys (not removed) made for another relying party id (D4).
    pub old_address: i64,
}

/// The counts for the settings card.
///
/// # Errors
///
/// Database errors.
pub fn counts(conn: &Conn, rp_id: Option<&str>) -> Result<KeyCounts> {
    let (people_with_keys, keys): (i64, i64) = conn.query_row(
        "SELECT COUNT(DISTINCT user_id), COUNT(*) FROM passkeys WHERE removed_at IS NULL",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (keys_only, keys_only_no_codes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*),
                COUNT(*) FILTER (WHERE NOT EXISTS (
                    SELECT 1 FROM recovery_codes c WHERE c.user_id = u.id))
           FROM users u
          WHERE u.two_step_on AND NOT u.disabled
            AND NOT EXISTS (SELECT 1 FROM two_step_credentials t WHERE t.user_id = u.id)
            AND EXISTS (SELECT 1 FROM passkeys k WHERE k.user_id = u.id AND k.removed_at IS NULL)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(KeyCounts {
        people_with_keys,
        keys,
        keys_only,
        keys_only_no_codes,
        old_address: count_old_address(conn, rp_id)?,
    })
}

/// Sets the stored "two-step verification is on" fact (D9).
///
/// # Errors
///
/// Database errors.
pub fn set_two_step_on(conn: &Conn, user_id: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE users SET two_step_on = TRUE, two_step_setup_required = FALSE,
                          two_step_reset_at = NULL, two_step_reset_by = NULL, updated_at = ?2
          WHERE id = ?1",
        params![user_id, now],
    )?;
    Ok(())
}

/// People (not disabled) who have at least one key that is not removed: user
/// id to (keys, whether any signs in).
///
/// # Errors
///
/// Database errors.
pub fn people_with_keys(conn: &Conn) -> Result<std::collections::HashMap<i64, (i64, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, COUNT(*), BOOL_OR(key_use = 'sign_in') FROM passkeys
          WHERE removed_at IS NULL GROUP BY user_id",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<i64>(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows.into_iter().collect())
}
