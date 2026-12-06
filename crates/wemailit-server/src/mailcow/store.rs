//! Mailcow control's rows (tables made by migration 3,
//! [`crate::store_pg_schema::MAILCOW_CONTROL`]). The API key is sealed in
//! `encrypted_secrets` under [`API_KEY_SLOT`]; nothing here holds a secret in the
//! clear (Reset Password links are stored as SHA-256 hashes).

use anyhow::Result;
use wemailit_sql::{params, Conn, OptionalExt};

use super::client::KeyRefusal;

/// The sealed API key's slot in `encrypted_secrets`.
pub const API_KEY_SLOT: &str = "mailcow_control/api_key";

/// What the saved key may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyAccess {
    /// Mailcow refuses every change with it.
    ReadOnly,
    /// Changes are possible (when Allow Changes is on).
    ReadWrite,
}

impl KeyAccess {
    /// Every value (the `CHECK` list of `mailcow_control.key_access`).
    pub const ALL: [Self; 2] = [Self::ReadOnly, Self::ReadWrite];

    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    fn parse(s: &str) -> Self {
        if s == "read_write" {
            Self::ReadWrite
        } else {
            Self::ReadOnly
        }
    }
}

/// The saved connection (without the key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    /// `https://host[:port]`.
    pub address: String,
    /// What the key may do.
    pub key_access: KeyAccess,
    /// When the key was saved.
    pub key_saved_at: i64,
    /// When the key was last tested and accepted.
    pub key_tested_at: i64,
    /// Allow Changes From WeMailIt.
    pub changes_allowed: bool,
    /// When the switch last changed.
    pub changes_changed_at: Option<i64>,
    /// Mailcow refused the saved key: when and why.
    pub key_refused: Option<(i64, KeyRefusal)>,
    /// Last answer from Mailcow.
    pub last_contact_at: Option<i64>,
    /// Mailcow's version, as it reported it.
    pub mailcow_version: Option<String>,
}

/// The saved connection.
///
/// # Errors
///
/// Database errors.
pub fn control(conn: &Conn) -> Result<Option<Control>> {
    let row = conn
        .query_row(
            "SELECT address, key_access, key_saved_at, key_tested_at, changes_allowed,
                    changes_changed_at, key_refused_at, key_refused_reason, last_contact_at,
                    mailcow_version
               FROM mailcow_control WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<i64>(2)?,
                    r.get::<i64>(3)?,
                    r.get::<bool>(4)?,
                    r.get::<Option<i64>>(5)?,
                    r.get::<Option<i64>>(6)?,
                    r.get::<Option<String>>(7)?,
                    r.get::<Option<i64>>(8)?,
                    r.get::<Option<String>>(9)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(
        |(
            address,
            access,
            saved,
            tested,
            allowed,
            changed,
            refused_at,
            reason,
            contact,
            version,
        )| {
            Control {
                address,
                key_access: KeyAccess::parse(&access),
                key_saved_at: saved,
                key_tested_at: tested,
                changes_allowed: allowed,
                changes_changed_at: changed,
                key_refused: refused_at.zip(reason.map(|r| KeyRefusal::parse(&r))),
                last_contact_at: contact,
                mailcow_version: version,
            }
        },
    ))
}

/// Saves a tested connection. The switch stays as it was only when the address
/// is the same and the new key can make changes; otherwise it is off.
///
/// # Errors
///
/// Database errors.
pub fn save_control(
    conn: &Conn,
    address: &str,
    access: KeyAccess,
    version: Option<&str>,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mailcow_control (id, address, key_access, key_saved_at, key_tested_at,
                                      changes_allowed, last_contact_at, mailcow_version, updated_at)
         VALUES (1, ?1, ?2, ?3, ?3, FALSE, ?3, ?4, ?3)
         ON CONFLICT (id) DO UPDATE SET
             changes_allowed = mailcow_control.changes_allowed
                               AND mailcow_control.address = excluded.address
                               AND excluded.key_access = 'read_write',
             address = excluded.address, key_access = excluded.key_access,
             key_saved_at = excluded.key_saved_at, key_tested_at = excluded.key_tested_at,
             key_refused_at = NULL, key_refused_reason = NULL,
             last_contact_at = excluded.last_contact_at,
             mailcow_version = excluded.mailcow_version, updated_at = excluded.updated_at",
        params![address, access.as_str(), now, version],
    )?;
    Ok(())
}

/// The saved key passed a Test: clears the refused mark, records what it may do.
/// The switch goes off if the key became read-only.
///
/// # Errors
///
/// Database errors.
pub fn key_tested(conn: &Conn, access: KeyAccess, version: Option<&str>, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mailcow_control SET key_tested_at = ?1, key_access = ?2,
                changes_allowed = changes_allowed AND ?2 = 'read_write',
                key_refused_at = NULL, key_refused_reason = NULL,
                last_contact_at = ?1, mailcow_version = COALESCE(?3, mailcow_version),
                updated_at = ?1
          WHERE id = 1",
        params![now, access.as_str(), version],
    )?;
    Ok(())
}

/// Mailcow refused the saved key: nothing calls Mailcow with it by itself until
/// it is tested again or replaced.
///
/// # Errors
///
/// Database errors.
pub fn mark_key_refused(conn: &Conn, reason: KeyRefusal, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mailcow_control SET key_refused_at = ?1, key_refused_reason = ?2, updated_at = ?1
          WHERE id = 1",
        params![now, reason.as_str()],
    )?;
    Ok(())
}

/// Mailcow refused a change because the saved key is read-only (403): the key
/// is recorded as read-only, the switch goes off, every session must confirm
/// again, and the audit log says so (actor `system`). One transaction.
///
/// # Errors
///
/// Database errors.
pub fn mark_read_only(conn: &Conn, now: i64) -> Result<()> {
    let tx = crate::store::write_tx(conn)?;
    let address: Option<(String, bool)> = tx
        .query_row(
            "SELECT address, changes_allowed FROM mailcow_control WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    tx.execute(
        "UPDATE mailcow_control SET key_access = 'read_only', changes_allowed = FALSE,
                changes_changed_at = ?1, updated_at = ?1
          WHERE id = 1",
        params![now],
    )?;
    clear_confirmed(&tx)?;
    if let Some((address, was_on)) = address {
        crate::store::audit(
            &tx,
            &crate::store::NewAudit {
                actor_user_id: None,
                actor: "system",
                action: "mailcow.key.read_only",
                client_ip: None,
                details: serde_json::json!({
                    "target": address, "result": "done",
                    "reason": "mailcow_refused_a_change_with_403", "changesTurnedOff": was_on
                }),
            },
            now,
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Records an answer from Mailcow.
///
/// # Errors
///
/// Database errors.
pub fn touch_contact(conn: &Conn, version: Option<&str>, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mailcow_control SET last_contact_at = ?1,
                mailcow_version = COALESCE(?2, mailcow_version)
          WHERE id = 1",
        params![now, version],
    )?;
    Ok(())
}

/// Turns Allow Changes From WeMailIt on or off. Returns `false` when there is no
/// connection, or turning on was asked with a read-only key.
///
/// # Errors
///
/// Database errors.
pub fn set_changes_allowed(conn: &Conn, on: bool, now: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE mailcow_control SET changes_allowed = ?1, changes_changed_at = ?2, updated_at = ?2
          WHERE id = 1 AND (NOT ?1 OR key_access = 'read_write')",
        params![on, now],
    )?;
    Ok(n == 1)
}

/// Forgets the connection: the row and the sealed key, and every session's
/// Mailcow confirmation. Open Reset Password links are withdrawn.
///
/// # Errors
///
/// Database errors.
pub fn remove_control(conn: &Conn, now: i64) -> Result<()> {
    conn.execute("DELETE FROM mailcow_control WHERE id = 1", [])?;
    crate::store::delete_secret(conn, API_KEY_SLOT)?;
    withdraw_all_links(conn, Withdrawal::ConnectionRemoved, now)?;
    clear_confirmed(conn)
}

// ---------------------------------------------------------------------------
// Confirm It Is You for Mailcow changes
// ---------------------------------------------------------------------------

/// Whether this session confirmed it is the administrator for Mailcow changes.
///
/// # Errors
///
/// Database errors.
pub fn session_confirmed(conn: &Conn, token_hash: &[u8]) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM mailcow_confirmed_sessions WHERE token_hash = ?1)",
        params![token_hash],
        |r| r.get(0),
    )?)
}

/// Records that this session confirmed it is the administrator.
///
/// # Errors
///
/// Database errors.
pub fn confirm_session(conn: &Conn, token_hash: &[u8], now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO mailcow_confirmed_sessions (token_hash, confirmed_at) VALUES (?1, ?2)
         ON CONFLICT (token_hash) DO NOTHING",
        params![token_hash, now],
    )?;
    Ok(())
}

/// Every session must confirm again (the key was replaced or removed, or the
/// switch was turned off).
///
/// # Errors
///
/// Database errors.
pub fn clear_confirmed(conn: &Conn) -> Result<()> {
    conn.execute("DELETE FROM mailcow_confirmed_sessions", [])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Reset Password links
// ---------------------------------------------------------------------------

/// A Reset Password link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordLink {
    /// The mailbox.
    pub mailbox: String,
    /// Expiry.
    pub expires_at: i64,
    /// Whether making it blocked the mailbox's sign-in (so setting the password
    /// allows it again).
    pub blocked_sign_in: bool,
}

/// Why a link stopped working before it was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withdrawal {
    /// Withdraw Link.
    Withdrawn,
    /// Block Sign-In (here or from People).
    SignInBlocked,
    /// Turn Off Mailbox, or the mailbox was found turned off.
    TurnedOff,
    /// A newer link for the same mailbox.
    Replaced,
    /// The connection was removed.
    ConnectionRemoved,
    /// The connection was saved with another address.
    AddressChanged,
    /// The person with this address was blocked in WeMailIt (Block Person,
    /// with or without the Mailcow block): a blocked person must not set a
    /// new mailbox password through an older link.
    PersonBlocked,
}

impl Withdrawal {
    /// Every reason (the `CHECK` list of `mailcow_password_links.withdrawn_reason`).
    pub const ALL: [Self; 7] = [
        Self::Withdrawn,
        Self::SignInBlocked,
        Self::TurnedOff,
        Self::Replaced,
        Self::ConnectionRemoved,
        Self::AddressChanged,
        Self::PersonBlocked,
    ];

    /// As stored and audited.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Withdrawn => "withdrawn",
            Self::SignInBlocked => "sign_in_blocked",
            Self::TurnedOff => "turned_off",
            Self::Replaced => "replaced",
            Self::ConnectionRemoved => "connection_removed",
            Self::AddressChanged => "address_changed",
            Self::PersonBlocked => "person_blocked",
        }
    }
}

/// A claim is given up after this long (a server that stopped while it used
/// the link): longer than any Mailcow call can take.
pub const CLAIM_SECONDS: i64 = 60;

/// Withdraws a mailbox's open links (also one a request is using right now:
/// that request then finds it withdrawn). The rows are kept. Returns how many.
/// An administrator's Block Sign-In or Turn Off also forgets the link block:
/// from then on the block is the administrator's, and no link lifts it. The
/// mailbox is matched without case (a person's address against the address
/// Mailcow gave the link; see `client::same_mailbox`).
///
/// # Errors
///
/// Database errors.
pub fn withdraw_links(conn: &Conn, mailbox: &str, why: Withdrawal, now: i64) -> Result<usize> {
    if matches!(why, Withdrawal::SignInBlocked | Withdrawal::TurnedOff) {
        clear_link_block(conn, mailbox)?;
    }
    Ok(conn.execute(
        "UPDATE mailcow_password_links SET withdrawn_at = ?2, withdrawn_reason = ?3
          WHERE lower(mailbox) = lower(?1) AND used_at IS NULL AND withdrawn_at IS NULL
            AND expires_at > ?2",
        params![mailbox, now, why.as_str()],
    )?)
}

/// Withdraws every open link (the connection was removed or moved), and
/// forgets every link block: on another Mailcow they mean nothing, and a block
/// WeMailIt cannot account for is never lifted by a link.
///
/// # Errors
///
/// Database errors.
pub fn withdraw_all_links(conn: &Conn, why: Withdrawal, now: i64) -> Result<usize> {
    conn.execute("DELETE FROM mailcow_link_blocks", [])?;
    Ok(conn.execute(
        "UPDATE mailcow_password_links SET withdrawn_at = ?1, withdrawn_reason = ?2
          WHERE used_at IS NULL AND withdrawn_at IS NULL AND expires_at > ?1",
        params![now, why.as_str()],
    )?)
}

/// A sign-in block WeMailIt set for a password link (see `mailcow_link_blocks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkBlock {
    /// Add Mailbox was sent and its answer did not come back.
    pub add_unconfirmed: bool,
}

/// Records that WeMailIt blocks (or is about to block) this mailbox's sign-in
/// for a password link. `add_unconfirmed` for Add Mailbox before it is sent.
///
/// # Errors
///
/// Database errors.
pub fn set_link_block(conn: &Conn, mailbox: &str, add_unconfirmed: bool, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO mailcow_link_blocks (mailbox, blocked_at, add_unconfirmed)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (mailbox) DO UPDATE SET blocked_at = ?2, add_unconfirmed = ?3",
        params![mailbox, now, add_unconfirmed],
    )?;
    Ok(())
}

/// The link block of a mailbox, if any.
///
/// # Errors
///
/// Database errors.
pub fn link_block(conn: &Conn, mailbox: &str) -> Result<Option<LinkBlock>> {
    Ok(conn
        .query_row(
            "SELECT add_unconfirmed FROM mailcow_link_blocks WHERE mailbox = ?1",
            params![mailbox],
            |r| {
                Ok(LinkBlock {
                    add_unconfirmed: r.get(0)?,
                })
            },
        )
        .optional()?)
}

/// Every mailbox with a link block.
///
/// # Errors
///
/// Database errors.
pub fn link_blocks(conn: &Conn) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT mailbox FROM mailcow_link_blocks")?;
    let rows = stmt
        .query_map([], |r| r.get::<String>(0))?
        .collect::<wemailit_sql::Result<std::collections::HashSet<_>>>()?;
    Ok(rows)
}

/// Forgets a mailbox's link block: an administrator set the state, the block
/// was lifted, or the mailbox was found not blocked.
///
/// # Errors
///
/// Database errors.
pub fn clear_link_block(conn: &Conn, mailbox: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM mailcow_link_blocks WHERE lower(mailbox) = lower(?1)",
        params![mailbox],
    )?;
    Ok(())
}

/// Stores a new link (its hash) and withdraws earlier unused links of the same
/// mailbox; also deletes WeMailIt's own rows of links that ended more than a
/// day ago.
///
/// # Errors
///
/// Database errors.
pub fn insert_link(
    conn: &Conn,
    token_hash: &[u8],
    mailbox: &str,
    created_by: &str,
    blocked_sign_in: bool,
    now: i64,
    expires_at: i64,
) -> Result<()> {
    withdraw_links(conn, mailbox, Withdrawal::Replaced, now)?;
    conn.execute(
        "DELETE FROM mailcow_password_links
          WHERE expires_at < ?1 OR used_at < ?1 OR withdrawn_at < ?1",
        params![now - 24 * 3600],
    )?;
    conn.execute(
        "INSERT INTO mailcow_password_links
             (token_hash, mailbox, created_by, created_at, expires_at, blocked_sign_in)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            token_hash,
            mailbox,
            created_by,
            now,
            expires_at,
            blocked_sign_in
        ],
    )?;
    Ok(())
}

/// An unused, unexpired, not withdrawn link.
///
/// # Errors
///
/// Database errors.
pub fn live_link(conn: &Conn, token_hash: &[u8], now: i64) -> Result<Option<PasswordLink>> {
    Ok(conn
        .query_row(
            "SELECT mailbox, expires_at, blocked_sign_in FROM mailcow_password_links
              WHERE token_hash = ?1 AND used_at IS NULL AND withdrawn_at IS NULL
                AND expires_at > ?2",
            params![token_hash, now],
            |r| {
                Ok(PasswordLink {
                    mailbox: r.get(0)?,
                    expires_at: r.get(1)?,
                    blocked_sign_in: r.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Claims a live link for one request ("in use"), so that two requests at once
/// cannot both set a password. `None` when it is not live or another request
/// is using it. Call inside a write transaction.
///
/// # Errors
///
/// Database errors.
pub fn claim_link(conn: &Conn, token_hash: &[u8], now: i64) -> Result<Option<PasswordLink>> {
    let n = conn.execute(
        "UPDATE mailcow_password_links SET claimed_at = ?2
          WHERE token_hash = ?1 AND used_at IS NULL AND withdrawn_at IS NULL
            AND expires_at > ?2 AND (claimed_at IS NULL OR claimed_at < ?3)",
        params![token_hash, now, now - CLAIM_SECONDS],
    )?;
    if n != 1 {
        return Ok(None);
    }
    live_link(conn, token_hash, now)
}

/// Gives a claimed link back: nothing was changed in Mailcow, so it works again.
///
/// # Errors
///
/// Database errors.
pub fn release_link(conn: &Conn, token_hash: &[u8]) -> Result<()> {
    conn.execute(
        "UPDATE mailcow_password_links SET claimed_at = NULL
          WHERE token_hash = ?1 AND used_at IS NULL",
        params![token_hash],
    )?;
    Ok(())
}

/// Marks a link used (also when it was withdrawn while it was in use: Mailcow
/// may already have the password). Returns whether it was withdrawn meanwhile.
///
/// # Errors
///
/// Database errors.
pub fn use_link(conn: &Conn, token_hash: &[u8], now: i64) -> Result<bool> {
    let withdrawn: Option<Option<i64>> = conn
        .query_row(
            "SELECT withdrawn_at FROM mailcow_password_links
              WHERE token_hash = ?1 AND used_at IS NULL",
            params![token_hash],
            |r| r.get(0),
        )
        .optional()?;
    conn.execute(
        "UPDATE mailcow_password_links SET used_at = ?2, claimed_at = NULL
          WHERE token_hash = ?1 AND used_at IS NULL",
        params![token_hash, now],
    )?;
    Ok(withdrawn.flatten().is_some())
}

/// Unused, unexpired, not withdrawn links per mailbox (for the Mailboxes list).
///
/// # Errors
///
/// Database errors.
pub fn open_links(conn: &Conn, now: i64) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT mailbox, expires_at FROM mailcow_password_links
          WHERE used_at IS NULL AND withdrawn_at IS NULL AND expires_at > ?1 ORDER BY mailbox",
    )?;
    let rows = stmt
        .query_map(params![now], |r| {
            Ok((r.get::<String>(0)?, r.get::<i64>(1)?))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// WeMailIt people (not provisional) by email address: `(public id, name,
/// administrator)`.
///
/// # Errors
///
/// Database errors.
pub fn people_by_email(
    conn: &Conn,
) -> Result<std::collections::HashMap<String, (String, String, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT email, public_id, name, role = 'administrator' FROM users WHERE NOT provisional",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<String>(0)?,
                (r.get::<String>(1)?, r.get::<String>(2)?, r.get::<bool>(3)?),
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows.into_iter().collect())
}

/// Whether anyone (also a provisional person) has this email address.
///
/// # Errors
///
/// Database errors.
pub fn email_taken(conn: &Conn, email: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1)",
        params![email],
        |r| r.get(0),
    )?)
}

/// The latest Mailcow control entries of the audit log (`mailcow.*`), newest
/// first.
///
/// # Errors
///
/// Database or JSON errors.
pub fn changes(conn: &Conn, limit: u32) -> Result<Vec<crate::store::AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, client_ip, details FROM audit_log
          WHERE action LIKE 'mailcow.%' ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit], |r| {
            Ok((
                r.get::<i64>(0)?,
                r.get::<i64>(1)?,
                r.get::<String>(2)?,
                r.get::<String>(3)?,
                r.get::<Option<String>>(4)?,
                r.get::<String>(5)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(id, at, actor, action, client_ip, details)| {
            Ok(crate::store::AuditEntry {
                id,
                at,
                actor,
                action,
                client_ip,
                details: serde_json::from_str(&details)?,
            })
        })
        .collect()
}
