//! Link Mailbox and the single sign-on self-link (people-and-devices.html,
//! views 1 and 2): table `mail_account_links` (see
//! [`crate::store_pg_schema::LINK_MAILBOX`]) and the person's own identity
//! links in `sso_identities`.
//!
//! Every function that reads, decides and writes is called inside the caller's
//! [`super::write_tx`]. Nothing here deletes mail or a person: Unlink marks the
//! account `unlinked` (it is hidden, its downloaded mail kept); the stored
//! password is removed by the mail engine.

use anyhow::Result;
use wemailit_sql::{params, Conn, OptionalExt};

use super::User;

/// What the person last did with one of their mail accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Shown (Link Mailbox, or Mailbox Login storing its password).
    Linked,
    /// Unlinked: hidden from every session and background sync, mail kept.
    Unlinked,
}

impl LinkState {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linked => "linked",
            Self::Unlinked => "unlinked",
        }
    }
}

/// One row of `mail_account_links`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLink {
    /// The mail engine's account id.
    pub account_id: i64,
    /// The mailbox address.
    pub email: String,
    /// What was last done.
    pub state: LinkState,
    /// When it was last linked here (`None` for an account Mailbox Login
    /// added before Link Mailbox existed).
    pub linked_at: Option<i64>,
}

/// The engine accounts of `owner` that are unlinked (hidden).
///
/// # Errors
///
/// Database errors.
pub fn hidden_accounts(conn: &Conn, owner: &str) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links
          WHERE owner = ?1 AND state = 'unlinked' ORDER BY account_id",
        params![owner],
        |r| r.get(0),
    )?)
}

/// The link record of one account of `owner`, if any.
///
/// # Errors
///
/// Database errors.
pub fn account_link(conn: &Conn, owner: &str, account_id: i64) -> Result<Option<AccountLink>> {
    Ok(conn
        .query_row(
            "SELECT account_id, email, state, linked_at FROM mail_account_links
              WHERE owner = ?1 AND account_id = ?2",
            params![owner, account_id],
            |r| {
                let state: String = r.get(2)?;
                Ok(AccountLink {
                    account_id: r.get(0)?,
                    email: r.get(1)?,
                    state: if state == "unlinked" {
                        LinkState::Unlinked
                    } else {
                        LinkState::Linked
                    },
                    linked_at: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// Records that `user` linked (or linked again) the account `account_id` of
/// `owner`. Returns whether it was hidden before (shown again now).
///
/// # Errors
///
/// Database errors.
pub fn mark_linked(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    now: i64,
) -> Result<bool> {
    let before = account_link(conn, owner, account_id)?;
    conn.execute(
        "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, linked_at,
                                         changed_at)
         VALUES (?1, ?2, ?3, ?4, 'linked', ?5, ?5)
         ON CONFLICT (owner, account_id) DO UPDATE SET
             user_id = excluded.user_id, email = excluded.email, state = 'linked',
             linked_at = excluded.linked_at, changed_at = excluded.changed_at",
        params![owner, account_id, user.id, email, now],
    )?;
    Ok(before.is_some_and(|b| b.state == LinkState::Unlinked))
}

/// Records that `user` unlinked the account `account_id` of `owner`: hidden
/// from now on. Returns `false` when it was already unlinked.
///
/// # Errors
///
/// Database errors.
pub fn mark_unlinked(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    now: i64,
) -> Result<bool> {
    let before = account_link(conn, owner, account_id)?;
    if before
        .as_ref()
        .is_some_and(|b| b.state == LinkState::Unlinked)
    {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, unlinked_at,
                                         changed_at)
         VALUES (?1, ?2, ?3, ?4, 'unlinked', ?5, ?5)
         ON CONFLICT (owner, account_id) DO UPDATE SET
             state = 'unlinked', unlinked_at = excluded.unlinked_at,
             changed_at = excluded.changed_at",
        params![owner, account_id, user.id, email, now],
    )?;
    Ok(true)
}

/// Every mailbox address in the link records of the person `user_id`, linked
/// or unlinked.
///
/// # Errors
///
/// Database errors.
pub fn emails_of_person(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT email FROM mail_account_links WHERE user_id = ?1 ORDER BY email",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// Every address a person has, with whether that person is an administrator:
/// each person's WeMailIt address, and each mailbox address in the link records
/// of each person (linked or unlinked). For deciding whose mailbox a Mailcow
/// address is.
///
/// # Errors
///
/// Database errors.
pub fn addresses_with_role(conn: &Conn) -> Result<Vec<(String, bool)>> {
    Ok(conn.query_map(
        "SELECT email, role = 'administrator' FROM users WHERE NOT provisional
         UNION ALL
         SELECT l.email, u.role = 'administrator'
           FROM mail_account_links l JOIN users u ON u.id = l.user_id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Whether a person other than `user_id` has the WeMailIt address `email`
/// (compared without case). Asked only after the mail server accepted the
/// mailbox's password, so the answer tells nothing to someone who does not
/// control the mailbox.
///
/// # Errors
///
/// Database errors.
pub fn address_of_another_person(conn: &Conn, user_id: i64, email: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE lower(email) = lower(?1) AND id <> ?2)",
        params![email, user_id],
        |r| r.get(0),
    )?)
}

// ---------------------------------------------------------------------------
// Single sign-on: the person's own links
// ---------------------------------------------------------------------------

/// One of the person's identity links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnSsoLink {
    /// Provider public id.
    pub provider_id: String,
    /// When the link was made.
    pub created_at: i64,
    /// When it was last used to sign in.
    pub last_used_at: Option<i64>,
}

/// The person's identity links, by provider.
///
/// # Errors
///
/// Database errors.
pub fn own_sso_links(conn: &Conn, user_id: i64) -> Result<Vec<OwnSsoLink>> {
    Ok(conn.query_map(
        "SELECT provider_id, created_at, last_used_at FROM sso_identities
          WHERE user_id = ?1 ORDER BY provider_id",
        params![user_id],
        |r| {
            Ok(OwnSsoLink {
                provider_id: r.get(0)?,
                created_at: r.get(1)?,
                last_used_at: r.get(2)?,
            })
        },
    )?)
}

/// Whether the identity `id` had its link to a person other than `user_id`
/// removed (by an administrator, or by that person's own Unlink): it is not
/// linked to anyone else by a self-link. Its own former person may link it
/// again (they prove both sides once more).
///
/// # Errors
///
/// Database errors.
pub fn identity_removed_from_another(
    conn: &Conn,
    id: &super::SsoIdentity<'_>,
    user_id: i64,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_removed_identities
                         WHERE provider_id = ?1 AND issuer = ?2 AND client_id = ?3
                           AND subject = ?4 AND user_id IS DISTINCT FROM ?5)",
        params![id.provider_id, id.issuer, id.client_id, id.subject, user_id],
        |r| r.get(0),
    )?)
}

/// Whether the last removal of `user_id`'s link to `provider_id` was not the
/// person's own Unlink: an administrator's Remove Link, or a provider change
/// that ended every link (security review M2).
///
/// # Errors
///
/// Database errors.
pub fn removed_by_administrator(conn: &Conn, user_id: i64, provider_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_link_history
                         WHERE user_id = ?1 AND provider_id = ?2
                           AND unlinked_at IS NOT NULL AND NOT unlinked_by_person)",
        params![user_id, provider_id],
        |r| r.get(0),
    )?)
}

/// Whether `user_id` may link themselves to the provider (`provider_id` under
/// its current `issuer` and `client_id`) as far as an administrator's removal
/// goes: yes unless an administrator removed their link and they hold no
/// unexpired re-link permission for it. A self-link uses the permission up
/// (the `sso_identity_linked` trigger clears it when the link is made).
///
/// # Errors
///
/// Database errors.
pub fn self_link_allowed_after_removal(
    conn: &Conn,
    user_id: i64,
    provider_id: &str,
    issuer: &str,
    client_id: &str,
    now: i64,
) -> Result<bool> {
    if !removed_by_administrator(conn, user_id, provider_id)? {
        return Ok(true);
    }
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_relink_allowances
                         WHERE user_id = ?1 AND provider_id = ?2 AND issuer = ?3
                           AND client_id = ?4 AND expires_at > ?5)",
        params![user_id, provider_id, issuer, client_id, now],
        |r| r.get(0),
    )?)
}

/// Links the identity `id` to `user_id` (the person's own link, made after the
/// person proved both sides). The caller has checked that nobody has the
/// identity and that the person has no link to the provider. The
/// `sso_identity_linked` trigger clears an administrator's "removed" mark of
/// the identity and the person's re-link permissions.
///
/// # Errors
///
/// Database errors (also a unique violation if either check was skipped).
pub fn insert_self_link(
    conn: &Conn,
    user_id: i64,
    id: &super::SsoIdentity<'_>,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            user_id,
            id.provider_id,
            id.issuer,
            id.client_id,
            id.subject,
            now
        ],
    )?;
    Ok(())
}
