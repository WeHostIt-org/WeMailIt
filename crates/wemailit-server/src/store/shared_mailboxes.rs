//! Shared mailboxes (design/mockups/add-another-mailbox.html): tables
//! `shared_mailboxes` and `shared_mailbox_people` (see
//! [`crate::store_pg_schema::SHARED_MAILBOXES`]). An administrator picks who
//! may open a mailbox that is nobody's own; those people add it themselves,
//! without its password. A person's link is a `mail_account_links` row with
//! `linked_by = 'shared'`, shown only while their pick stands.
//!
//! Mailbox addresses here are normalised (`mailcow::client::normalise_address`).
//! Every function that reads, decides and writes is called inside the caller's
//! [`super::write_tx`]. No mail is ever deleted.

use anyhow::Result;
use wemailit_sql::{params, Conn, OptionalExt};

/// Somebody who may open a shared mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    /// The person's row id.
    pub user_id: i64,
    /// Their public id.
    pub public_id: String,
    /// Their name.
    pub name: String,
    /// Their WeMailIt address.
    pub email: String,
    /// They are blocked: they cannot open it now.
    pub blocked: bool,
    /// They added it to their mail.
    pub added: bool,
}

/// A shared mailbox and who may open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedMailbox {
    /// The mailbox.
    pub mailbox: String,
    /// The address of the Mailcow it was shared on.
    pub mailcow: String,
    /// When it was shared.
    pub shared_at: i64,
    /// Who may open it, by name.
    pub people: Vec<Picked>,
}

/// Every shared mailbox, by address.
///
/// # Errors
///
/// Database errors.
pub fn all(conn: &Conn) -> Result<Vec<SharedMailbox>> {
    let mut out = conn.query_map(
        "SELECT mailbox, created_at, mailcow FROM shared_mailboxes ORDER BY mailbox",
        [],
        |r| {
            Ok(SharedMailbox {
                mailbox: r.get(0)?,
                shared_at: r.get(1)?,
                mailcow: r.get(2)?,
                people: Vec::new(),
            })
        },
    )?;
    let people = conn.query_map(
        "SELECT p.mailbox, u.id, u.public_id, u.name, u.email, u.disabled,
                EXISTS (SELECT 1 FROM mail_account_links l
                         WHERE l.user_id = u.id AND lower(l.email) = p.mailbox
                           AND l.linked_by = 'shared' AND l.state = 'linked')
           FROM shared_mailbox_people p JOIN users u ON u.id = p.user_id
          ORDER BY lower(u.name), u.id",
        [],
        |r| {
            Ok((
                r.get::<String>(0)?,
                Picked {
                    user_id: r.get(1)?,
                    public_id: r.get(2)?,
                    name: r.get(3)?,
                    email: r.get(4)?,
                    blocked: r.get(5)?,
                    added: r.get(6)?,
                },
            ))
        },
    )?;
    for (mailbox, person) in people {
        if let Ok(i) = out.binary_search_by(|s| s.mailbox.as_str().cmp(&mailbox)) {
            out[i].people.push(person);
        } else if let Some(s) = out.iter_mut().find(|s| s.mailbox == mailbox) {
            // The database may sort addresses by another rule.
            s.people.push(person);
        }
    }
    Ok(out)
}

/// The address of the Mailcow `mailbox` was shared on; `None`: not shared.
///
/// # Errors
///
/// Database errors.
pub fn shared_on(conn: &Conn, mailbox: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT mailcow FROM shared_mailboxes WHERE mailbox = ?1",
            params![mailbox],
            |r| r.get(0),
        )
        .optional()?)
}

/// Shares `mailbox` of the Mailcow at `mailcow`, with nobody yet. `false`: it is
/// shared already.
///
/// # Errors
///
/// Database errors.
pub fn share(conn: &Conn, mailbox: &str, mailcow: &str, by: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "INSERT INTO shared_mailboxes (mailbox, mailcow, shared_by, created_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (mailbox) DO NOTHING",
        params![mailbox, mailcow, by, now],
    )? == 1)
}

/// Lets `user_id` open `mailbox`. `false`: they could already.
///
/// # Errors
///
/// Database errors.
pub fn pick(conn: &Conn, mailbox: &str, user_id: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "INSERT INTO shared_mailbox_people (mailbox, user_id, added_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (mailbox, user_id) DO NOTHING",
        params![mailbox, user_id, now],
    )? == 1)
}

/// Takes `user_id` off the list of `mailbox`. `false`: they were not on it.
/// Their link must be ended with it ([`end_link`]).
///
/// # Errors
///
/// Database errors.
pub fn unpick(conn: &Conn, mailbox: &str, user_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM shared_mailbox_people WHERE mailbox = ?1 AND user_id = ?2",
        params![mailbox, user_id],
    )? == 1)
}

/// Stops sharing `mailbox`: its list goes too. The links must be ended with it
/// ([`end_link`]).
///
/// # Errors
///
/// Database errors.
pub fn stop_sharing(conn: &Conn, mailbox: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM shared_mailboxes WHERE mailbox = ?1",
        params![mailbox],
    )? == 1)
}

/// Row ids and names of the people on the list of `mailbox`.
///
/// # Errors
///
/// Database errors.
pub fn picked(conn: &Conn, mailbox: &str) -> Result<Vec<(i64, String)>> {
    Ok(conn.query_map(
        "SELECT u.id, u.name FROM shared_mailbox_people p JOIN users u ON u.id = p.user_id
          WHERE p.mailbox = ?1 ORDER BY lower(u.name), u.id",
        params![mailbox],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Whether `user_id` may open `mailbox` now: picked, and not blocked.
///
/// # Errors
///
/// Database errors.
pub fn may_open(conn: &Conn, user_id: i64, mailbox: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM shared_mailbox_people p JOIN users u ON u.id = p.user_id
                         WHERE p.mailbox = ?1 AND p.user_id = ?2
                           AND NOT u.disabled AND NOT u.provisional)",
        params![mailbox, user_id],
        |r| r.get(0),
    )?)
}

/// Every address that is somebody's own mailbox, with their name: each
/// person's WeMailIt address (also of one still signing in for the first
/// time), and each mailbox somebody linked as their own (with its password, or
/// at single sign-on) and still has.
///
/// # Errors
///
/// Database errors.
pub fn own_mailboxes(conn: &Conn) -> Result<Vec<(String, i64, String)>> {
    Ok(conn.query_map(
        "SELECT email, id, name FROM users
         UNION ALL
         SELECT l.email, u.id, u.name
           FROM mail_account_links l JOIN users u ON u.id = l.user_id
          WHERE l.linked_by IN ('password', 'single_sign_on') AND l.state = 'linked'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

/// A shared mailbox somebody added and can open now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedLink {
    /// The person's row id.
    pub user_id: i64,
    /// Their name.
    pub name: String,
    /// The engine account.
    pub account_id: i64,
    /// The mailbox.
    pub mailbox: String,
    /// When they added it.
    pub linked_at: i64,
}

/// Every link to a shared mailbox that is shown now, by name.
///
/// # Errors
///
/// Database errors.
pub fn links(conn: &Conn) -> Result<Vec<SharedLink>> {
    Ok(conn.query_map(
        "SELECT u.id, u.name, l.account_id, lower(l.email), coalesce(l.linked_at, l.changed_at)
           FROM mail_account_links l
           JOIN users u ON u.id = l.user_id
           JOIN shared_mailbox_people p ON p.user_id = u.id AND p.mailbox = lower(l.email)
          WHERE l.linked_by = 'shared' AND l.state = 'linked' AND NOT u.disabled
          ORDER BY lower(u.name), u.id, l.account_id",
        [],
        |r| {
            Ok(SharedLink {
                user_id: r.get(0)?,
                name: r.get(1)?,
                account_id: r.get(2)?,
                mailbox: r.get(3)?,
                linked_at: r.get(4)?,
            })
        },
    )?)
}

/// The shared mailboxes `user_id` may open, by address.
///
/// # Errors
///
/// Database errors.
pub fn given_to(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT mailbox FROM shared_mailbox_people WHERE user_id = ?1 ORDER BY mailbox",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// Ends the link of `user_id` to the shared `mailbox`: hidden, and its app
/// password waits to be turned off in Mailcow. Returns the engine owner and
/// account of what ended; its stored password must be erased by the caller. A
/// mailbox the person has in another way (its password, Link To Me) is left
/// alone.
///
/// # Errors
///
/// Database errors.
pub fn end_link(conn: &Conn, user_id: i64, mailbox: &str, now: i64) -> Result<Vec<(String, i64)>> {
    let ended = conn.query_map(
        "UPDATE mail_account_links
            SET state = 'unlinked', unlinked_at = ?3, changed_at = ?3
          WHERE user_id = ?1 AND lower(email) = ?2 AND linked_by = 'shared' AND state = 'linked'
          RETURNING owner, account_id",
        params![user_id, mailbox, now],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !ended.is_empty() {
        conn.execute(
            "UPDATE mailbox_app_passwords
                SET state = 'ending', changed_at = ?3, attempts = 0, next_try_at = ?3
              WHERE user_id = ?1 AND lower(mailbox) = ?2 AND linked_by = 'shared'
                AND state IN ('asked', 'in_use')",
            params![user_id, mailbox, now],
        )?;
    }
    Ok(ended)
}

/// Public id, name and address of everyone who can be picked: they can sign in.
///
/// # Errors
///
/// Database errors.
pub fn choices(conn: &Conn) -> Result<Vec<(String, String, String)>> {
    Ok(conn.query_map(
        "SELECT public_id, name, email FROM users
          WHERE NOT disabled AND NOT provisional ORDER BY lower(name), id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

/// Whether the shared `mailbox` is in `user_id`'s mail now.
///
/// # Errors
///
/// Database errors.
pub fn has_added(conn: &Conn, user_id: i64, mailbox: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM mail_account_links
                         WHERE user_id = ?1 AND lower(email) = lower(?2)
                           AND linked_by = 'shared' AND state = 'linked')",
        params![user_id, mailbox],
        |r| r.get(0),
    )?)
}

/// The account numbers of `user_id`'s shared mailboxes (linked or ended: both
/// keep their downloaded mail). An Add that failed leaves its number here
/// although the account is gone.
///
/// # Errors
///
/// Database errors.
pub fn accounts(conn: &Conn, user_id: i64) -> Result<Vec<i64>> {
    Ok(conn.query_map(
        "SELECT account_id FROM mail_account_links WHERE user_id = ?1 AND linked_by = 'shared'",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// The mailboxes `user_id` has in their mail in another way than as a shared one.
///
/// # Errors
///
/// Database errors.
pub fn linked_otherwise(conn: &Conn, user_id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT email FROM mail_account_links
          WHERE user_id = ?1 AND linked_by <> 'shared' AND state = 'linked' ORDER BY email",
        params![user_id],
        |r| r.get(0),
    )?)
}
