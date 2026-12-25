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

/// How a mailbox was linked: whose it is, and what keeps it linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedBy {
    /// With the mailbox's own password: the person's own.
    Password,
    /// Link To Me: somebody else's, for an administrator.
    Administrator,
    /// Because of the person's single sign-on account: their own.
    SingleSignOn,
    /// A shared mailbox an administrator picked the person for: nobody's own.
    Shared,
}

impl LinkedBy {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Administrator => "administrator",
            Self::SingleSignOn => "single_sign_on",
            Self::Shared => "shared",
        }
    }

    /// From the stored value.
    ///
    /// # Errors
    ///
    /// A value this version does not know.
    pub fn of(s: &str) -> Result<Self> {
        Ok(match s {
            "password" => Self::Password,
            "administrator" => Self::Administrator,
            "single_sign_on" => Self::SingleSignOn,
            "shared" => Self::Shared,
            other => anyhow::bail!("unknown kind of mailbox link {other:?}"),
        })
    }

    /// Through an app password WeMailIt made in Mailcow, which has to be turned
    /// off there when the link ends.
    pub fn through_app_password(self) -> bool {
        self != Self::Password
    }

    /// The person's own mailbox: the one Mailbox Login signs them in with. What
    /// the mail server says about somebody else's or a shared one is nothing
    /// about them.
    pub fn is_own(self) -> bool {
        matches!(self, Self::Password | Self::SingleSignOn)
    }
}

/// SQL: whether the link `l` (`mail_account_links`) may be shown now, whatever
/// still has to be tidied up. One rule for each `linked_by`; a kind without a
/// rule is never shown.
///
/// - `administrator`: its person is an administrator who is not blocked
///   (link-to-me.html, D14).
/// - `single_sign_on`: its person is not blocked, the mailbox is connected, and
///   the provider account it was connected for is still theirs
///   (single-sign-on-mail.html, D6 and D12).
/// - `shared`: its person is not blocked and still picked for the mailbox
///   (add-another-mailbox.html, D6).
const MAY_BE_SHOWN: &str = "(CASE l.linked_by
    WHEN 'password' THEN TRUE
    WHEN 'administrator' THEN EXISTS (
        SELECT 1 FROM users u
         WHERE u.id = l.user_id AND u.role = 'administrator' AND NOT u.disabled)
    WHEN 'single_sign_on' THEN EXISTS (
        SELECT 1 FROM users u
          JOIN sso_mailboxes m ON m.user_id = u.id AND m.disconnected_at IS NULL
          JOIN sso_identities i ON i.user_id = u.id AND i.provider_id = m.provider_id
               AND i.issuer = m.issuer AND i.client_id = m.client_id AND i.subject = m.subject
         WHERE u.id = l.user_id AND NOT u.disabled AND lower(m.mailbox) = lower(l.email))
    WHEN 'shared' THEN EXISTS (
        SELECT 1 FROM users u
          JOIN shared_mailbox_people s ON s.user_id = u.id AND s.mailbox = lower(l.email)
         WHERE u.id = l.user_id AND NOT u.disabled)
    ELSE FALSE END)";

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
    /// How it was last linked.
    pub linked_by: LinkedBy,
}

/// The engine accounts of `owner` that are hidden: unlinked, or no longer
/// allowed (`MAY_BE_SHOWN`: at once, whatever still has to be tidied up).
///
/// # Errors
///
/// Database errors.
pub fn hidden_accounts(conn: &Conn, owner: &str) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        &format!(
            "SELECT l.account_id FROM mail_account_links l
              WHERE l.owner = ?1 AND (l.state = 'unlinked' OR NOT {MAY_BE_SHOWN})
              ORDER BY l.account_id"
        ),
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
    let row: Option<(i64, String, String, Option<i64>, String)> = conn
        .query_row(
            "SELECT account_id, email, state, linked_at, linked_by FROM mail_account_links
              WHERE owner = ?1 AND account_id = ?2",
            params![owner, account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    row.map(|(account_id, email, state, linked_at, linked_by)| {
        Ok(AccountLink {
            account_id,
            email,
            state: if state == "unlinked" {
                LinkState::Unlinked
            } else {
                LinkState::Linked
            },
            linked_at,
            linked_by: LinkedBy::of(&linked_by)?,
        })
    })
    .transpose()
}

/// Records that `user` linked (or linked again) the account `account_id` of
/// `owner` with the mailbox's password. Returns whether it was hidden before
/// (shown again now). One linked through an app password until now does not
/// need it from here on: that waits to be turned off in Mailcow.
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
    if account_link(conn, owner, account_id)?.is_some_and(|l| l.linked_by.through_app_password()) {
        conn.execute(
            "UPDATE mailbox_app_passwords
                SET state = 'ending', changed_at = ?3, attempts = 0, next_try_at = ?3
              WHERE user_id = ?1 AND lower(mailbox) = lower(?2)
                AND state IN ('asked', 'in_use')",
            params![user.id, email, now],
        )?;
    }
    mark_linked_by(
        conn,
        owner,
        account_id,
        user,
        email,
        LinkedBy::Password,
        now,
    )
}

/// Records, before the mail engine stores the new account `account_id` and its
/// password, that it is being linked (`by` whom, through an app password):
/// hidden until [`mark_linked_by`] shows it together with its audit entry. A process that ends in between leaves a hidden account, never one
/// that looks like the person's own.
///
/// # Errors
///
/// Database errors.
pub fn mark_being_linked(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    by: LinkedBy,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, unlinked_at,
                                         changed_at, linked_by)
         VALUES (?1, ?2, ?3, ?4, 'unlinked', ?5, ?5, ?6)",
        params![owner, account_id, user.id, email, now, by.as_str()],
    )?;
    Ok(())
}

/// The hidden accounts of `user_id` for `mailbox` last linked `by`, with their
/// engine owner: a password still stored for one is left from a link that was
/// cut off.
///
/// # Errors
///
/// Database errors.
pub fn hidden_accounts_linked_by(
    conn: &Conn,
    user_id: i64,
    mailbox: &str,
    by: LinkedBy,
) -> Result<Vec<(String, i64)>> {
    Ok(conn.query_map(
        "SELECT owner, account_id FROM mail_account_links
          WHERE user_id = ?1 AND lower(email) = lower(?2)
            AND linked_by = ?3 AND state = 'unlinked'
          ORDER BY account_id",
        params![user_id, mailbox, by.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// As [`mark_linked`], for a link of any kind. Ends no app password.
///
/// # Errors
///
/// Database errors.
pub fn mark_linked_by(
    conn: &Conn,
    owner: &str,
    account_id: i64,
    user: &User,
    email: &str,
    by: LinkedBy,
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
        params![owner, account_id, user.id, email, now, by.as_str()],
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
          WHERE user_id = ?1 AND linked_by IN ('password', 'single_sign_on') ORDER BY email",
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
          WHERE l.linked_by IN ('password', 'single_sign_on')",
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

/// The people with links that must end: still marked linked, but not allowed
/// any more (`MAY_BE_SHOWN`). Row id and public id of each.
///
/// # Errors
///
/// Database errors.
pub fn people_whose_links_end(conn: &Conn) -> Result<Vec<(i64, String)>> {
    Ok(conn.query_map(
        &format!(
            "SELECT DISTINCT p.id, p.public_id
               FROM mail_account_links l JOIN users p ON p.id = l.user_id
              WHERE l.state = 'linked' AND NOT {MAY_BE_SHOWN}
              ORDER BY p.id"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A link that ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedLink {
    /// The engine account.
    pub account_id: i64,
    /// The mailbox.
    pub mailbox: String,
    /// How it was linked.
    pub linked_by: LinkedBy,
}

/// Ends the links of the person `user_id` that are not allowed any more
/// (`MAY_BE_SHOWN`): hidden, and the app passwords made for them wait to be
/// turned off in Mailcow. So do those a blocked person's links were still being
/// made with. Returns each link that ended now.
///
/// # Errors
///
/// Database errors.
pub fn end_links_not_allowed(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<EndedLink>> {
    let rows: Vec<(i64, String, String)> = conn.query_map(
        &format!(
            "UPDATE mail_account_links l
                SET state = 'unlinked', unlinked_at = ?2, changed_at = ?2
              WHERE l.user_id = ?1 AND l.state = 'linked' AND NOT {MAY_BE_SHOWN}
              RETURNING l.account_id, l.email, l.linked_by"
        ),
        params![user_id, now],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut ended = Vec::new();
    for (account_id, mailbox, by) in rows {
        conn.execute(
            "UPDATE mailbox_app_passwords
                SET state = 'ending', changed_at = ?4, attempts = 0, next_try_at = ?4
              WHERE user_id = ?1 AND lower(mailbox) = lower(?2) AND linked_by = ?3
                AND state IN ('asked', 'in_use')",
            params![user_id, mailbox, by, now],
        )?;
        ended.push(EndedLink {
            account_id,
            mailbox,
            linked_by: LinkedBy::of(&by)?,
        });
    }
    conn.execute(
        "UPDATE mailbox_app_passwords
            SET state = 'ending', changed_at = ?2, attempts = 0, next_try_at = ?2
          WHERE user_id = ?1 AND state = 'asked'
            AND EXISTS (SELECT 1 FROM users u WHERE u.id = ?1 AND u.disabled)",
        params![user_id, now],
    )?;
    Ok(ended)
}

/// The engine accounts of `owner` whose last link was Link To Me or to a shared
/// mailbox (linked or ended): not the person's own mailbox.
///
/// # Errors
///
/// Database errors.
pub fn administrator_accounts(conn: &Conn, owner: &str) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links
          WHERE owner = ?1 AND linked_by IN ('administrator', 'shared') ORDER BY account_id",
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
/// then their own linked ones (with the password or by single sign-on).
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
              WHERE l.linked_by IN ('password', 'single_sign_on') AND l.state = 'linked') p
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

/// The person's own mailboxes that are linked: with the password or by single
/// sign-on.
///
/// # Errors
///
/// Database errors.
pub fn shown_own_mailboxes(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT email FROM mail_account_links
          WHERE user_id = ?1 AND linked_by IN ('password', 'single_sign_on')
            AND state = 'linked' ORDER BY email",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// The engine accounts of the person `user_id` that are linked `by` this kind of
/// link now.
///
/// # Errors
///
/// Database errors.
pub fn accounts_linked_by(conn: &Conn, user_id: i64, by: LinkedBy) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links
          WHERE user_id = ?1 AND linked_by = ?2 AND state = 'linked' ORDER BY account_id",
        params![user_id, by.as_str()],
        |r| r.get(0),
    )?)
}

/// The mailboxes being linked `by` this kind of link for `user_id` now.
///
/// # Errors
///
/// Database errors.
pub fn mailboxes_being_linked(
    conn: &Conn,
    user_id: i64,
    by: LinkedBy,
    now: i64,
) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT mailbox FROM mailbox_app_passwords
          WHERE user_id = ?1 AND state = 'asked' AND next_try_at > ?2 AND linked_by = ?3",
        params![user_id, now, by.as_str()],
        |r| r.get(0),
    )?)
}

/// One app password WeMailIt asked Mailcow for that may still be on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxAppPassword {
    /// The row.
    pub id: i64,
    /// Whose link it is for (row id).
    pub user_id: i64,
    /// The kind of link.
    pub linked_by: LinkedBy,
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

fn app_password_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<Result<MailboxAppPassword>> {
    let by: String = r.get(8)?;
    let linked_by = match LinkedBy::of(&by) {
        Ok(by) => by,
        Err(e) => return Ok(Err(e)),
    };
    Ok(Ok(MailboxAppPassword {
        linked_by,
        id: r.get(0)?,
        user_id: r.get(1)?,
        mailbox: r.get(2)?,
        app_name: r.get(3)?,
        app_id: r.get(4)?,
        attempts: r.get(5)?,
        created_at: r.get(6)?,
        mailcow: r.get(7)?,
    }))
}

/// Remembers the app password `app_name` before the Mailcow at the address
/// `mailcow` is asked for it.
/// `retry_at`: from when the background may turn it off if it is still not
/// known to be in use (the request that asked for it has long ended).
///
/// # Errors
///
/// Database errors.
#[allow(clippy::too_many_arguments)] // one column each
pub fn insert_app_password(
    conn: &Conn,
    user_id: i64,
    by: LinkedBy,
    mailbox: &str,
    mailcow: &str,
    app_name: &str,
    retry_at: i64,
    now: i64,
) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO mailbox_app_passwords
             (user_id, mailbox, app_name, state, created_at, changed_at, next_try_at, mailcow,
              linked_by)
         VALUES (?1, ?2, ?3, 'asked', ?4, ?4, ?5, ?6, ?7) RETURNING id",
        params![
            user_id,
            mailbox,
            app_name,
            now,
            retry_at,
            mailcow,
            by.as_str()
        ],
        |r| r.get(0),
    )?)
}

/// Marks an app password that was asked for as the one in use. `false` when it
/// is no longer waiting for that (given up, or its person was blocked meanwhile).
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
    conn.query_map(
        "SELECT id, user_id, mailbox, app_name, app_id, attempts, created_at, mailcow,
                linked_by
           FROM mailbox_app_passwords
          WHERE user_id = ?1 AND lower(mailbox) = lower(?2) AND state <> 'ended'
          ORDER BY id",
        params![user_id, mailbox],
        app_password_row,
    )?
    .into_iter()
    .collect()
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
    conn.query_map(
        "SELECT id, user_id, mailbox, app_name, app_id, attempts, created_at, mailcow,
                linked_by
           FROM mailbox_app_passwords
          WHERE state IN ('asked', 'ending') AND next_try_at <= ?1 AND mailcow = ?3
          ORDER BY next_try_at, id LIMIT ?2",
        params![now, limit, mailcow],
        app_password_row,
    )?
    .into_iter()
    .collect()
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
