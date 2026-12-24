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
    /// Linked with Link To Me (an administrator, through an app password).
    pub by_administrator: bool,
}

/// The engine accounts of `owner` that are hidden: unlinked, or linked with
/// Link To Me by somebody who is no longer an administrator or is blocked
/// (link-to-me.html, D14: at once, whatever still has to be tidied up).
///
/// # Errors
///
/// Database errors.
pub fn hidden_accounts(conn: &Conn, owner: &str) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links l
          WHERE owner = ?1
            AND (state = 'unlinked'
                 OR (linked_by = 'administrator'
                     AND NOT EXISTS (SELECT 1 FROM users u
                                      WHERE u.id = l.user_id AND u.role = 'administrator'
                                        AND NOT u.disabled)))
          ORDER BY account_id",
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
            "SELECT account_id, email, state, linked_at, linked_by = 'administrator'
               FROM mail_account_links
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
                    by_administrator: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Records that `user` linked (or linked again) the account `account_id` of
/// `owner` with the mailbox's password. Returns whether it was hidden before
/// (shown again now). One linked with Link To Me until now is the person's own
/// from here on: its app password waits to be turned off in Mailcow.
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
    if account_link(conn, owner, account_id)?.is_some_and(|l| l.by_administrator) {
        conn.execute(
            "UPDATE mailbox_app_passwords
                SET state = 'ending', changed_at = ?3, attempts = 0, next_try_at = ?3
              WHERE user_id = ?1 AND lower(mailbox) = lower(?2)
                AND state IN ('asked', 'in_use')",
            params![user.id, email, now],
        )?;
    }
    mark_linked_by(conn, owner, account_id, user, email, "password", now)
}

/// Records, before the mail engine stores the new account `account_id` and its
/// password, that Link To Me is adding it: hidden, and somebody else's mailbox,
/// until [`mark_linked_to_administrator`] shows it together with its audit
/// entry. A process that ends in between leaves a hidden account, never one
/// that looks like the person's own.
///
/// # Errors
///
/// Database errors.
pub fn mark_being_linked_to_administrator(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, unlinked_at,
                                         changed_at, linked_by)
         VALUES (?1, ?2, ?3, ?4, 'unlinked', ?5, ?5, 'administrator')",
        params![owner, account_id, user.id, email, now],
    )?;
    Ok(())
}

/// The hidden Link To Me accounts of `user_id` for `mailbox`, with their
/// engine owner: a password still stored for one is left from a link that was
/// cut off.
///
/// # Errors
///
/// Database errors.
pub fn hidden_administrator_accounts(
    conn: &Conn,
    user_id: i64,
    mailbox: &str,
) -> Result<Vec<(String, i64)>> {
    Ok(conn.query_map(
        "SELECT owner, account_id FROM mail_account_links
          WHERE user_id = ?1 AND lower(email) = lower(?2)
            AND linked_by = 'administrator' AND state = 'unlinked'
          ORDER BY account_id",
        params![user_id, mailbox],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// As [`mark_linked`], for Link To Me: linked by an administrator, through an
/// app password.
///
/// # Errors
///
/// Database errors.
pub fn mark_linked_to_administrator(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    now: i64,
) -> Result<bool> {
    mark_linked_by(conn, owner, account_id, user, email, "administrator", now)
}

fn mark_linked_by(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    linked_by: &str,
    now: i64,
) -> Result<bool> {
    let before = account_link(conn, owner, account_id)?;
    conn.execute(
        "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, linked_at,
                                         changed_at, linked_by)
         VALUES (?1, ?2, ?3, ?4, 'linked', ?5, ?5, ?6)
         ON CONFLICT (owner, account_id) DO UPDATE SET
             user_id = excluded.user_id, email = excluded.email, state = 'linked',
             linked_at = excluded.linked_at, changed_at = excluded.changed_at,
             linked_by = excluded.linked_by",
        params![owner, account_id, user.id, email, now, linked_by],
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
/// or unlinked. Not those of Link To Me: they are not the person's own.
///
/// # Errors
///
/// Database errors.
pub fn emails_of_person(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT email FROM mail_account_links
          WHERE user_id = ?1 AND linked_by = 'password' ORDER BY email",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// Every address a person has, with whether that person is an administrator:
/// each person's WeMailIt address, and each mailbox address in the link records
/// of each person (linked or unlinked; not Link To Me, which opens somebody
/// else's mailbox). For deciding whose mailbox a Mailcow address is.
///
/// # Errors
///
/// Database errors.
pub fn addresses_with_role(conn: &Conn) -> Result<Vec<(String, bool)>> {
    Ok(conn.query_map(
        "SELECT email, role = 'administrator' FROM users WHERE NOT provisional
         UNION ALL
         SELECT l.email, u.role = 'administrator'
           FROM mail_account_links l JOIN users u ON u.id = l.user_id
          WHERE l.linked_by = 'password'",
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
// Link To Me (link-to-me.html)
// ---------------------------------------------------------------------------

/// A mailbox an administrator linked to themselves with Link To Me, shown now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdministratorLink {
    /// The administrator's row id.
    pub user_id: i64,
    /// Their public id.
    pub public_id: String,
    /// Their name.
    pub name: String,
    /// The engine account.
    pub account_id: i64,
    /// The mailbox.
    pub mailbox: String,
    /// When it was linked.
    pub linked_at: i64,
}

/// Every Link To Me link that is shown now (its administrator is still one and
/// is not blocked), oldest first.
///
/// # Errors
///
/// Database errors.
pub fn administrator_links(conn: &Conn) -> Result<Vec<AdministratorLink>> {
    Ok(conn.query_map(
        "SELECT u.id, u.public_id, u.name, l.account_id, l.email, coalesce(l.linked_at, l.changed_at)
           FROM mail_account_links l JOIN users u ON u.id = l.user_id
          WHERE l.linked_by = 'administrator' AND l.state = 'linked'
            AND u.role = 'administrator' AND NOT u.disabled
          ORDER BY 6, u.id, l.account_id",
        [],
        |r| {
            Ok(AdministratorLink {
                user_id: r.get(0)?,
                public_id: r.get(1)?,
                name: r.get(2)?,
                account_id: r.get(3)?,
                mailbox: r.get(4)?,
                linked_at: r.get(5)?,
            })
        },
    )?)
}

/// Link To Me links that must end (D14): still marked linked while their
/// person is blocked or not an administrator. Row id and public id of each
/// such person.
///
/// # Errors
///
/// Database errors.
pub fn people_whose_administrator_links_end(conn: &Conn) -> Result<Vec<(i64, String)>> {
    Ok(conn.query_map(
        "SELECT DISTINCT u.id, u.public_id
           FROM mail_account_links l JOIN users u ON u.id = l.user_id
          WHERE l.linked_by = 'administrator' AND l.state = 'linked'
            AND (u.disabled OR u.role <> 'administrator')
          ORDER BY u.id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Ends every Link To Me link of the person `user_id`: hidden, and their app
/// passwords wait to be turned off in Mailcow. Returns the engine account and
/// the mailbox of each link that ended now.
///
/// # Errors
///
/// Database errors.
pub fn end_administrator_links(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<(i64, String)>> {
    let ended = conn.query_map(
        "UPDATE mail_account_links
            SET state = 'unlinked', unlinked_at = ?2, changed_at = ?2
          WHERE user_id = ?1 AND linked_by = 'administrator' AND state = 'linked'
          RETURNING account_id, email",
        params![user_id, now],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    conn.execute(
        "UPDATE mailbox_app_passwords
            SET state = 'ending', changed_at = ?2, attempts = 0, next_try_at = ?2
          WHERE user_id = ?1 AND state IN ('asked', 'in_use')",
        params![user_id, now],
    )?;
    Ok(ended)
}

/// The engine accounts of `owner` whose last link was Link To Me (linked or
/// ended): somebody else's mailbox.
///
/// # Errors
///
/// Database errors.
pub fn administrator_accounts(conn: &Conn, owner: &str) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links
          WHERE owner = ?1 AND linked_by = 'administrator' ORDER BY account_id",
        params![owner],
        |r| r.get(0),
    )?)
}

/// Whose mailbox an address is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxPerson {
    /// The mailbox address.
    pub mailbox: String,
    /// The person's row id.
    pub user_id: i64,
    /// Their name.
    pub name: String,
}

/// Every mailbox that is a WeMailIt person's: their WeMailIt address first,
/// then the mailboxes they linked with the password.
///
/// # Errors
///
/// Database errors.
pub fn people_with_mailboxes(conn: &Conn) -> Result<Vec<MailboxPerson>> {
    Ok(conn.query_map(
        "SELECT mailbox, id, name FROM (
             SELECT email AS mailbox, id, name, 0 AS kind FROM users WHERE NOT provisional
             UNION ALL
             SELECT l.email, u.id, u.name, 1
               FROM mail_account_links l JOIN users u ON u.id = l.user_id
              WHERE l.linked_by = 'password' AND l.state = 'linked') p
          ORDER BY kind, id, mailbox",
        [],
        |r| {
            Ok(MailboxPerson {
                mailbox: r.get(0)?,
                user_id: r.get(1)?,
                name: r.get(2)?,
            })
        },
    )?)
}

/// The mailboxes `user_id` linked with the password and did not unlink.
///
/// # Errors
///
/// Database errors.
pub fn shown_own_mailboxes(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT email FROM mail_account_links
          WHERE user_id = ?1 AND linked_by = 'password' AND state = 'linked' ORDER BY email",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// The mailboxes Link To Me works on for `user_id` now.
///
/// # Errors
///
/// Database errors.
pub fn mailboxes_being_linked(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT mailbox FROM mailbox_app_passwords
          WHERE user_id = ?1 AND state = 'asked' AND next_try_at > ?2",
        params![user_id, now],
        |r| r.get(0),
    )?)
}

/// One app password Link To Me asked Mailcow for that may still be on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxAppPassword {
    /// The row.
    pub id: i64,
    /// The administrator's row id.
    pub user_id: i64,
    /// The mailbox.
    pub mailbox: String,
    /// The address of the Mailcow it was made in.
    pub mailcow: String,
    /// Its name in Mailcow.
    pub app_name: String,
    /// Its id in Mailcow, once known.
    pub app_id: Option<i64>,
    /// How often turning it off was tried.
    pub attempts: i64,
    /// When it was asked for.
    pub created_at: i64,
}

fn app_password_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<MailboxAppPassword> {
    Ok(MailboxAppPassword {
        id: r.get(0)?,
        user_id: r.get(1)?,
        mailbox: r.get(2)?,
        app_name: r.get(3)?,
        app_id: r.get(4)?,
        attempts: r.get(5)?,
        created_at: r.get(6)?,
        mailcow: r.get(7)?,
    })
}

/// Remembers the app password `app_name` before the Mailcow at the address
/// `mailcow` is asked for it.
/// `retry_at`: from when the background may turn it off if it is still not
/// known to be in use (the request that asked for it has long ended).
///
/// # Errors
///
/// Database errors.
pub fn insert_app_password(
    conn: &Conn,
    user_id: i64,
    mailbox: &str,
    mailcow: &str,
    app_name: &str,
    retry_at: i64,
    now: i64,
) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO mailbox_app_passwords
             (user_id, mailbox, app_name, state, created_at, changed_at, next_try_at, mailcow)
         VALUES (?1, ?2, ?3, 'asked', ?4, ?4, ?5, ?6) RETURNING id",
        params![user_id, mailbox, app_name, now, retry_at, mailcow],
        |r| r.get(0),
    )?)
}

/// Marks an app password that was asked for as the one in use. `false` when it
/// is no longer waiting for that (its administrator was blocked meanwhile).
///
/// # Errors
///
/// Database errors.
pub fn app_password_in_use(conn: &Conn, id: i64, app_id: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE mailbox_app_passwords SET state = 'in_use', app_id = ?2, changed_at = ?3
          WHERE id = ?1 AND state = 'asked'",
        params![id, app_id, now],
    )? == 1)
}

/// The app passwords of `user_id` for `mailbox` that may still be on in
/// Mailcow.
///
/// # Errors
///
/// Database errors.
pub fn open_app_passwords(
    conn: &Conn,
    user_id: i64,
    mailbox: &str,
) -> Result<Vec<MailboxAppPassword>> {
    Ok(conn.query_map(
        "SELECT id, user_id, mailbox, app_name, app_id, attempts, created_at, mailcow
           FROM mailbox_app_passwords
          WHERE user_id = ?1 AND lower(mailbox) = lower(?2) AND state <> 'ended'
          ORDER BY id",
        params![user_id, mailbox],
        app_password_row,
    )?)
}

/// The app passwords the background may turn off now in the Mailcow at the
/// address `mailcow`. Those made in another one wait until it is set up again.
///
/// # Errors
///
/// Database errors.
pub fn app_passwords_to_end(
    conn: &Conn,
    mailcow: &str,
    now: i64,
    limit: i64,
) -> Result<Vec<MailboxAppPassword>> {
    Ok(conn.query_map(
        "SELECT id, user_id, mailbox, app_name, app_id, attempts, created_at, mailcow
           FROM mailbox_app_passwords
          WHERE state IN ('asked', 'ending') AND next_try_at <= ?1 AND mailcow = ?3
          ORDER BY next_try_at, id LIMIT ?2",
        params![now, limit, mailcow],
        app_password_row,
    )?)
}

/// WeMailIt no longer uses the app password: it waits to be turned off in
/// Mailcow, in the background from `next_try_at`.
///
/// # Errors
///
/// Database errors.
pub fn app_password_ending(conn: &Conn, id: i64, next_try_at: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mailbox_app_passwords
            SET state = 'ending', changed_at = ?3, attempts = attempts + 1, next_try_at = ?2
          WHERE id = ?1 AND state <> 'ended'",
        params![id, next_try_at, now],
    )?;
    Ok(())
}

/// The app password is off in Mailcow, or not there.
///
/// # Errors
///
/// Database errors.
pub fn app_password_ended(conn: &Conn, id: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mailbox_app_passwords SET state = 'ended', changed_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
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
