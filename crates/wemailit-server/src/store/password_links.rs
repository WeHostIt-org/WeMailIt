//! Reset WeMailIt Password (design/mockups/admin-password-reset.html): table
//! `account_password_links` and the stopped password
//! (`password_credentials.stopped_at`), made by
//! [`crate::store_pg_schema::ADMIN_PASSWORD_LINKS`].
//!
//! A link is stored only as SHA-256 of its token. At most one link per person
//! is open (not used and not withdrawn; a unique partial index). Every function
//! that reads, decides and writes is called inside the caller's
//! [`super::write_tx`]. The only rows deleted are links that ended more than
//! [`KEEP_SECONDS`] ago (protocol state, not data); nothing else is deleted
//! here apart from the sessions and trusted browsers a password change ends.

use anyhow::Result;
use wemailit_sql::{params, Conn, OptionalExt};

/// How long a link works.
pub const LINK_SECONDS: i64 = 24 * 3600;

/// How long a link's row is kept after it ended (for the rate limits, the
/// panel and the next sign-in notice); older rows are deleted when a new link
/// is made.
pub const KEEP_SECONDS: i64 = 30 * 24 * 3600;

/// Why an open link stopped before it was used (`withdrawn_reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withdrawal {
    /// An administrator pressed Withdraw Link.
    Withdrawn,
    /// A newer link for the same person was made.
    NewLink,
    /// The person was blocked (Block Person).
    Blocked,
    /// The person changed their own password.
    PasswordChanged,
}

impl Withdrawal {
    /// Every value (the `CHECK` list of `account_password_links.withdrawn_reason`).
    pub const ALL: [Self; 4] = [
        Self::Withdrawn,
        Self::NewLink,
        Self::Blocked,
        Self::PasswordChanged,
    ];

    /// The stored value, also the audit entry's `why`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Withdrawn => "withdrawn",
            Self::NewLink => "new_link",
            Self::Blocked => "blocked",
            Self::PasswordChanged => "password_changed",
        }
    }
}

/// A person's WeMailIt password, as far as these links care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordState {
    /// They have a WeMailIt password (a stopped one counts).
    pub has_password: bool,
    /// When an administrator stopped it with a link, until a new one is set.
    pub stopped_at: Option<i64>,
}

/// The person's password state.
///
/// # Errors
///
/// Database errors.
pub fn password_state(conn: &Conn, user_id: i64) -> Result<PasswordState> {
    let row: Option<Option<i64>> = conn
        .query_row(
            "SELECT stopped_at FROM password_credentials WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(PasswordState {
        has_password: row.is_some(),
        stopped_at: row.flatten(),
    })
}

/// Stops the person's current password: signing in with it fails like a
/// wrong password until a new one is set ([`super::set_password`] clears it).
/// The hash is kept.
///
/// # Errors
///
/// Database errors.
pub fn stop_password(conn: &Conn, user_id: i64, by: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE password_credentials SET stopped_at = ?2, stopped_by = ?3
          WHERE user_id = ?1 AND stopped_at IS NULL",
        params![user_id, now, by],
    )?;
    Ok(())
}

/// The person's open link, for the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenLink {
    /// When it was made.
    pub created_at: i64,
    /// When it stops working.
    pub expires_at: i64,
    /// Who made it: the administrator's name, or "server command".
    pub made_by: String,
    /// Making it stopped the current password.
    pub stopped_password: bool,
}

/// The person's open, unexpired link, if any.
///
/// # Errors
///
/// Database errors.
pub fn open_link(conn: &Conn, user_id: i64, now: i64) -> Result<Option<OpenLink>> {
    Ok(conn
        .query_row(
            "SELECT l.created_at, l.expires_at, COALESCE(u.name, l.created_by), l.stopped_password
               FROM account_password_links l
               LEFT JOIN users u ON u.id = l.created_by_user_id
              WHERE l.user_id = ?1 AND l.used_at IS NULL AND l.withdrawn_at IS NULL
                AND l.expires_at > ?2",
            params![user_id, now],
            |r| {
                Ok(OpenLink {
                    created_at: r.get(0)?,
                    expires_at: r.get(1)?,
                    made_by: r.get(2)?,
                    stopped_password: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// Links an administrator made since `since`: how many, and when the oldest
/// of them was made (for the wait).
///
/// # Errors
///
/// Database errors.
pub fn made_by_since(conn: &Conn, admin_id: i64, since: i64) -> Result<(i64, Option<i64>)> {
    Ok(conn.query_row(
        "SELECT COUNT(*), MIN(created_at) FROM account_password_links
          WHERE created_by_user_id = ?1 AND created_at > ?2",
        params![admin_id, since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Links made for a person by administrators (not by the server command)
/// since `since`: how many, and when the oldest was made.
///
/// # Errors
///
/// Database errors.
pub fn made_for_since(conn: &Conn, user_id: i64, since: i64) -> Result<(i64, Option<i64>)> {
    Ok(conn.query_row(
        "SELECT COUNT(*), MIN(created_at) FROM account_password_links
          WHERE user_id = ?1 AND created_at > ?2 AND created_by_user_id IS NOT NULL",
        params![user_id, since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Withdraws the person's open links (expired ones too, so the one-open
/// index stays free). Returns whether one of them still worked.
///
/// # Errors
///
/// Database errors.
pub fn withdraw(conn: &Conn, user_id: i64, by: &str, why: Withdrawal, now: i64) -> Result<bool> {
    let live: i64 = conn.query_row(
        "SELECT COUNT(*) FROM account_password_links
          WHERE user_id = ?1 AND used_at IS NULL AND withdrawn_at IS NULL AND expires_at > ?2",
        params![user_id, now],
        |r| r.get(0),
    )?;
    conn.execute(
        "UPDATE account_password_links
            SET withdrawn_at = ?2, withdrawn_by = ?3, withdrawn_reason = ?4
          WHERE user_id = ?1 AND used_at IS NULL AND withdrawn_at IS NULL",
        params![user_id, now, by, why.as_str()],
    )?;
    Ok(live > 0)
}

/// A new link to store.
#[derive(Debug, Clone, Copy)]
pub struct NewLink<'a> {
    /// SHA-256 of the token.
    pub token_hash: &'a [u8; 32],
    /// For whom.
    pub user_id: i64,
    /// Who made it (an address, or "server command").
    pub created_by: &'a str,
    /// The administrator, or `None` for the server command.
    pub created_by_user_id: Option<i64>,
    /// Making it stopped the current password.
    pub stopped_password: bool,
    /// Made from the recovery sign-in.
    pub from_recovery: bool,
}

/// Stores a new link (its hash), after the caller withdrew the open one; also
/// deletes rows of links that ended more than [`KEEP_SECONDS`] ago. Returns
/// when it stops working.
///
/// # Errors
///
/// Database errors (also when another link is still open).
pub fn insert(conn: &Conn, link: &NewLink<'_>, now: i64) -> Result<i64> {
    conn.execute(
        "DELETE FROM account_password_links WHERE expires_at < ?1",
        params![now - KEEP_SECONDS],
    )?;
    let expires_at = now + LINK_SECONDS;
    conn.execute(
        "INSERT INTO account_password_links
             (token_hash, user_id, created_by, created_by_user_id, created_at, expires_at,
              stopped_password, from_recovery)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            link.token_hash.as_slice(),
            link.user_id,
            link.created_by,
            link.created_by_user_id,
            now,
            expires_at,
            link.stopped_password,
            link.from_recovery
        ],
    )?;
    Ok(expires_at)
}

/// A link that still works, and its person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveLink {
    /// The person's internal id.
    pub user_id: i64,
    /// The person's address.
    pub email: String,
    /// When it stops working.
    pub expires_at: i64,
}

/// The link with this hash if it still works: not used, not withdrawn, not
/// expired, for a person who is not blocked and has a WeMailIt password. A
/// link made from a recovery session never works for an administrator, also
/// one promoted after it was made (security review H1).
///
/// # Errors
///
/// Database errors.
pub fn live_link(conn: &Conn, token_hash: &[u8; 32], now: i64) -> Result<Option<LiveLink>> {
    Ok(conn
        .query_row(
            "SELECT l.user_id, u.email, l.expires_at
               FROM account_password_links l JOIN users u ON u.id = l.user_id
              WHERE l.token_hash = ?1 AND l.used_at IS NULL AND l.withdrawn_at IS NULL
                AND l.expires_at > ?2 AND NOT u.disabled AND NOT u.provisional
                AND NOT (l.from_recovery AND u.role = 'administrator')
                AND EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id)",
            params![token_hash.as_slice(), now],
            |r| {
                Ok(LiveLink {
                    user_id: r.get(0)?,
                    email: r.get(1)?,
                    expires_at: r.get(2)?,
                })
            },
        )
        .optional()?)
}

/// What [`use_link`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedLink {
    /// The person's internal id.
    pub user_id: i64,
    /// The person's address.
    pub email: String,
    /// Who made the link.
    pub created_by: String,
}

/// Marks a live link used, in one statement (two requests at once cannot both
/// use it). `None` when it no longer works. The caller sets the password in
/// the same transaction, or rolls back.
///
/// # Errors
///
/// Database errors.
pub fn use_link(
    conn: &Conn,
    token_hash: &[u8; 32],
    client_ip: &str,
    label: &str,
    now: i64,
) -> Result<Option<UsedLink>> {
    let Some(live) = live_link(conn, token_hash, now)? else {
        return Ok(None);
    };
    let created_by: Option<String> = conn
        .query_row(
            "UPDATE account_password_links SET used_at = ?2, used_ip = ?3, used_label = ?4
              WHERE token_hash = ?1 AND used_at IS NULL AND withdrawn_at IS NULL
                AND expires_at > ?2
              RETURNING created_by",
            params![token_hash.as_slice(), now, client_ip, label],
            |r| r.get(0),
        )
        .optional()?;
    Ok(created_by.map(|created_by| UsedLink {
        user_id: live.user_id,
        email: live.email,
        created_by,
    }))
}

/// The one-time notice at the person's next sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Who made the link: the administrator's name, or "server command".
    pub made_by: String,
    /// When it was made.
    pub made_at: i64,
    /// When the password was set with it.
    pub set_at: i64,
    /// The browser it was used from (a label such as "Firefox on Windows").
    pub from_label: Option<String>,
    /// The client address it was used from.
    pub from_ip: Option<String>,
}

/// The newest link used for the person whose notice they have not seen.
///
/// # Errors
///
/// Database errors.
pub fn pending_notice(conn: &Conn, user_id: i64) -> Result<Option<Notice>> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(u.name, l.created_by), l.created_at, l.used_at, l.used_label,
                    l.used_ip
               FROM account_password_links l
               LEFT JOIN users u ON u.id = l.created_by_user_id
              WHERE l.user_id = ?1 AND l.used_at IS NOT NULL AND l.notice_seen_at IS NULL
              ORDER BY l.used_at DESC LIMIT 1",
            params![user_id],
            |r| {
                Ok(Notice {
                    made_by: r.get(0)?,
                    made_at: r.get(1)?,
                    set_at: r.get(2)?,
                    from_label: r.get(3)?,
                    from_ip: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Marks every notice of the person seen. Returns how many there were.
///
/// # Errors
///
/// Database errors.
pub fn dismiss_notice(conn: &Conn, user_id: i64, now: i64) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE account_password_links SET notice_seen_at = ?2
          WHERE user_id = ?1 AND used_at IS NOT NULL AND notice_seen_at IS NULL",
        params![user_id, now],
    )?)
}

/// The person's web sessions (for the audit entry's `sessionsEnded`).
///
/// # Errors
///
/// Database errors.
pub fn session_count(conn: &Conn, user_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sessions WHERE user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// The names of the person's linked desktop apps (locked ones too; not those
/// unlinked or being unlinked), oldest first.
///
/// # Errors
///
/// Database errors.
pub fn linked_app_names(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT name FROM devices
          WHERE user_id = ?1 AND unlinked_at IS NULL AND unlink_requested_at IS NULL
          ORDER BY linked_at, id",
        params![user_id],
        |r| r.get(0),
    )?)
}
