//! Mail for people who sign in with single sign-on
//! (design/mockups/single-sign-on-mail.html): whether, and by whom, the Mailcow
//! mailbox with a person's address may be connected to them. Tables
//! `sso_mail_sign_ins` and `sso_mailboxes`
//! ([`crate::store_pg_schema::SSO_MAIL`]).
//!
//! [`facts`] reads everything a decision needs and [`Facts::allowed`] decides.
//! Both run before Mailcow is asked, and again inside the transaction that
//! records the connection: what changed in between counts.

use std::collections::HashMap;

use anyhow::Result;
use wemailit_sql::{params, Conn, OptionalExt};

use super::{SsoIdentity, StoredProvider, User};
use crate::mailcow::client::{mailbox_key, same_mailbox_any_form};
use crate::settings::MailAccess;

/// How long WeMailIt waits after the first app password made for nothing.
const FIRST_WAIT_SECONDS: i64 = 900;

/// Who connected a mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectedBy {
    /// WeMailIt, because the provider is set to Automatically.
    Automatic,
    /// An administrator, for the person.
    Administrator,
    /// The person, again after it ended or stopped working.
    Person,
}

impl ConnectedBy {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Administrator => "administrator",
            Self::Person => "person",
        }
    }
}

/// Who ended a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectedBy {
    /// The person. Never connected again by itself.
    Person,
    /// An administrator. Only an administrator connects it again.
    Administrator,
    /// It ended with the person's sign-in: blocked, or the provider account was
    /// removed.
    Ended,
}

impl DisconnectedBy {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Administrator => "administrator",
            Self::Ended => "ended",
        }
    }

    fn of(s: &str) -> Self {
        match s {
            "person" => Self::Person,
            "ended" => Self::Ended,
            // Anything unknown is the strictest.
            _ => Self::Administrator,
        }
    }
}

/// What the provider sent at the person's last sign-in, and how the last try
/// ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    /// Issuer.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Subject.
    pub subject: String,
    /// The address, normalised; `None` without a usable one.
    pub address: Option<String>,
    /// The provider marked it as verified.
    pub email_verified: bool,
    /// Why the mailbox could not be connected (a reason class); `None` when
    /// nothing was wrong, or nobody looked yet.
    pub problem: Option<String>,
    /// When Mailcow was last asked about it.
    pub checked_at: Option<i64>,
    /// When the person signed in.
    pub signed_in_at: i64,
    /// Before this no app password is asked for by itself: the last ones were
    /// made for nothing.
    pub next_try_at: Option<i64>,
}

/// The mailbox connected to a person, now or before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    /// The provider it was connected for.
    pub provider_id: String,
    /// Issuer.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Subject.
    pub subject: String,
    /// The mailbox.
    pub mailbox: String,
    /// When.
    pub connected_at: i64,
    /// By whom (the stored value of [`ConnectedBy`]).
    pub connected_by: String,
    /// The administrator's name.
    pub connected_by_name: Option<String>,
    /// When and by whom it ended.
    pub disconnected: Option<(i64, DisconnectedBy)>,
    /// The administrator's name.
    pub disconnected_by_name: Option<String>,
}

/// Everything a decision needs, for one person and one provider.
#[derive(Debug, Clone)]
pub struct Facts {
    /// Single Sign-On is on. While it is off nothing is connected, but what is
    /// connected stays, and can be disconnected.
    pub enabled: bool,
    /// The person.
    pub user: User,
    /// The provider as it is now.
    pub provider: StoredProvider,
    /// The person's last sign-in with the provider account that is linked to
    /// them now; `None` when there was none since this exists.
    pub sign_in: Option<SignIn>,
    /// The subject of the account of `provider` that is linked to them now.
    pub subject: Option<String>,
    /// The mailbox connected now or before.
    pub connected: Option<Connected>,
    /// `connected` is not ended, and the provider account it was connected for
    /// (maybe another provider's) is still linked to them.
    pub live: bool,
    /// Another person whose mailbox the person's address is.
    pub other: Option<Other>,
    /// The person linked the mailbox themselves with its password: still
    /// linked (`true`), or unlinked (`false`).
    pub own_link: Option<bool>,
}

/// Another WeMailIt person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Other {
    /// Public id.
    pub public_id: String,
    /// Name.
    pub name: String,
}

/// Why a mailbox is not connected. The words are the reason classes of the
/// audit log and of `sso_mail_sign_ins.problem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Single Sign-On is off.
    SingleSignOnOff,
    /// The person is blocked, or has not finished joining.
    NotSignedIn,
    /// They have to sign in again: nothing is known of the provider account that
    /// is linked now, or the provider was set to Automatically after it.
    SignInAgain,
    /// The provider sent no usable address, or another one than the person's
    /// WeMailIt address.
    AddressDiffers,
    /// The address is another person's, or they linked the mailbox.
    BelongsToOther,
    /// The person has it already, linked with its password.
    LinkedWithPassword,
    /// Connected before for another provider account or another mailbox: it
    /// never moves by itself.
    ConnectedElsewhere,
    /// The person disconnected it.
    DisconnectedByPerson,
    /// An administrator disconnected it.
    DisconnectedByAdministrator,
    /// The provider's setting is Ask An Administrator.
    AskAnAdministrator,
    /// The provider's setting is Off.
    Off,
}

impl Refused {
    /// The reason class.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleSignOnOff => "single_sign_on_off",
            Self::NotSignedIn => "not_signed_in",
            Self::SignInAgain => "sign_in_again",
            Self::AddressDiffers => "address_differs",
            Self::BelongsToOther => "belongs_to_other",
            Self::LinkedWithPassword => "linked_with_password",
            Self::ConnectedElsewhere => "connected_elsewhere",
            Self::DisconnectedByPerson => "disconnected_by_person",
            Self::DisconnectedByAdministrator => "disconnected_by_administrator",
            Self::AskAnAdministrator => "ask_an_administrator",
            Self::Off => "off",
        }
    }
}

impl Facts {
    /// The connection is the one of this provider account and this mailbox.
    fn is_same(&self, c: &Connected) -> bool {
        c.provider_id == self.provider.public_id
            && c.issuer == self.provider.issuer
            && c.client_id == self.provider.client_id
            && self.subject.as_ref() == Some(&c.subject)
            && c.mailbox.eq_ignore_ascii_case(&self.user.email)
    }

    /// Whether the mailbox is connected now, for whichever of the person's
    /// provider accounts.
    pub fn is_connected(&self) -> bool {
        self.live
            && self
                .connected
                .as_ref()
                .is_some_and(|c| c.mailbox.eq_ignore_ascii_case(&self.user.email))
    }

    /// Whether `by` may connect the mailbox with the person's WeMailIt address
    /// to them now (D3, D5 to D8 and D12).
    ///
    /// # Errors
    ///
    /// Why not.
    pub fn allowed(&self, by: ConnectedBy) -> Result<(), Refused> {
        if !self.enabled {
            return Err(Refused::SingleSignOnOff);
        }
        if self.user.disabled || self.user.provisional {
            return Err(Refused::NotSignedIn);
        }
        let Some(sign_in) = &self.sign_in else {
            return Err(Refused::SignInAgain);
        };
        // Exactly the person's address, and exactly what this provider account
        // sent. Whether it is marked as verified does not matter (D3): that is
        // what the setting, or the administrator, vouches for.
        if sign_in.address.as_deref() != Some(self.user.email.as_str()) {
            return Err(Refused::AddressDiffers);
        }
        if self.other.is_some() {
            return Err(Refused::BelongsToOther);
        }
        if self.own_link == Some(true) {
            return Err(Refused::LinkedWithPassword);
        }
        if by == ConnectedBy::Administrator {
            return Ok(());
        }
        if self.own_link == Some(false) {
            return Err(Refused::DisconnectedByPerson);
        }
        let mut before = false;
        if let Some(c) = &self.connected {
            match c.disconnected {
                Some((_, DisconnectedBy::Administrator)) => {
                    return Err(Refused::DisconnectedByAdministrator)
                }
                Some((_, DisconnectedBy::Person)) if by == ConnectedBy::Automatic => {
                    return Err(Refused::DisconnectedByPerson)
                }
                _ => {}
            }
            if !self.is_same(c) {
                return Err(Refused::ConnectedElsewhere);
            }
            // The same mailbox for the same provider account: it was allowed
            // then, so the person may connect it again (D12).
            before = true;
        }
        match self.provider.mail_access {
            _ if before && by == ConnectedBy::Person => Ok(()),
            // The administrator vouched for what the provider sends from then on.
            MailAccess::Automatic
                if self
                    .provider
                    .mail_automatic_since
                    .is_some_and(|since| sign_in.signed_in_at >= since) =>
            {
                Ok(())
            }
            MailAccess::Automatic => Err(Refused::SignInAgain),
            MailAccess::Ask => Err(Refused::AskAnAdministrator),
            MailAccess::Off => Err(Refused::Off),
        }
    }
}

/// Remembers what the provider sent at a sign-in. `address`: normalised and
/// ASCII, or `None`. A changed address or account forgets the last problem, but
/// not how often Mailcow was asked for nothing.
///
/// # Errors
///
/// Database errors.
pub fn record_sign_in(
    conn: &Conn,
    user_id: i64,
    id: &SsoIdentity<'_>,
    address: Option<&str>,
    email_verified: bool,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sso_mail_sign_ins (user_id, provider_id, issuer, client_id, subject, address,
                                        email_verified, signed_in_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             problem = CASE WHEN sso_mail_sign_ins.address IS NOT DISTINCT FROM excluded.address
                                 AND sso_mail_sign_ins.subject = excluded.subject
                            THEN sso_mail_sign_ins.problem END,
             checked_at = CASE WHEN sso_mail_sign_ins.address IS NOT DISTINCT FROM excluded.address
                                    AND sso_mail_sign_ins.subject = excluded.subject
                               THEN sso_mail_sign_ins.checked_at END,
             issuer = excluded.issuer, client_id = excluded.client_id, subject = excluded.subject,
             address = excluded.address, email_verified = excluded.email_verified,
             signed_in_at = excluded.signed_in_at",
        params![
            user_id,
            id.provider_id,
            id.issuer,
            id.client_id,
            id.subject,
            address,
            email_verified,
            now
        ],
    )?;
    Ok(())
}

/// How the last look at Mailcow for the person ended: `None`, nothing wrong.
///
/// # Errors
///
/// Database errors.
pub fn set_problem(
    conn: &Conn,
    user_id: i64,
    provider_id: &str,
    problem: Option<&str>,
    now: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE sso_mail_sign_ins SET problem = ?3, checked_at = ?4
          WHERE user_id = ?1 AND provider_id = ?2",
        params![user_id, provider_id, problem, now],
    )?;
    Ok(())
}

/// Counts an app password that was made for nothing: WeMailIt asks for the next
/// one by itself only after a while, each time longer.
///
/// # Errors
///
/// Database errors.
pub fn made_for_nothing(conn: &Conn, user_id: i64, provider_id: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE sso_mail_sign_ins
            SET tries = tries + 1,
                next_try_at = ?3::bigint
                    + least(?4::bigint * (1::bigint << least(tries, 10)::int), 86400)
          WHERE user_id = ?1 AND provider_id = ?2",
        params![user_id, provider_id, now, FIRST_WAIT_SECONDS],
    )?;
    Ok(())
}

/// The provider the person last signed in with, among those whose account is
/// linked to them now.
///
/// # Errors
///
/// Database errors.
pub fn last_provider(conn: &Conn, user_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT i.provider_id FROM sso_identities i
               LEFT JOIN sso_mail_sign_ins s
                      ON s.user_id = i.user_id AND s.provider_id = i.provider_id
              WHERE i.user_id = ?1
              ORDER BY s.signed_in_at DESC NULLS LAST, i.id LIMIT 1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// The provider the person's mailbox is connected for now.
///
/// # Errors
///
/// Database errors.
pub fn live_provider(conn: &Conn, user_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT m.provider_id FROM sso_mailboxes m
               JOIN sso_identities i ON i.user_id = m.user_id AND i.provider_id = m.provider_id
                    AND i.issuer = m.issuer AND i.client_id = m.client_id
                    AND i.subject = m.subject
              WHERE m.user_id = ?1 AND m.disconnected_at IS NULL",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// The mailbox connected to the person, now or before.
///
/// # Errors
///
/// Database errors.
pub fn connected(conn: &Conn, user_id: i64) -> Result<Option<Connected>> {
    Ok(conn
        .query_row(
            "SELECT provider_id, issuer, client_id, subject, mailbox, connected_at, connected_by,
                    connected_by_name, disconnected_at, disconnected_by, disconnected_by_name
               FROM sso_mailboxes WHERE user_id = ?1",
            params![user_id],
            |r| {
                let at: Option<i64> = r.get(8)?;
                let by: Option<String> = r.get(9)?;
                Ok(Connected {
                    provider_id: r.get(0)?,
                    issuer: r.get(1)?,
                    client_id: r.get(2)?,
                    subject: r.get(3)?,
                    mailbox: r.get(4)?,
                    connected_at: r.get(5)?,
                    connected_by: r.get(6)?,
                    connected_by_name: r.get(7)?,
                    disconnected: at.map(|at| {
                        (
                            at,
                            by.as_deref()
                                .map_or(DisconnectedBy::Administrator, DisconnectedBy::of),
                        )
                    }),
                    disconnected_by_name: r.get(10)?,
                })
            },
        )
        .optional()?)
}

/// What is the same for everybody, read once for a page with many people.
pub struct Shared {
    enabled: bool,
    providers: Vec<StoredProvider>,
    /// Whose each mailbox is ([`mailbox_key`]).
    people: HashMap<String, Vec<i64>>,
}

/// Reads [`Shared`].
///
/// # Errors
///
/// Database errors.
pub fn shared(conn: &Conn) -> Result<Shared> {
    let mut people: HashMap<String, Vec<i64>> = HashMap::new();
    for p in super::links::people_with_mailboxes(conn)? {
        people
            .entry(mailbox_key(&p.mailbox))
            .or_default()
            .push(p.user_id);
    }
    Ok(Shared {
        enabled: super::sign_in(conn)?.is_some_and(|s| s.sso_enabled),
        providers: super::providers(conn)?,
        people,
    })
}

/// Everything a decision needs for `user_id` and the provider `provider_id`.
/// `None` when the person or the provider is gone.
///
/// # Errors
///
/// Database errors.
pub fn facts(conn: &Conn, user_id: i64, provider_id: &str) -> Result<Option<Facts>> {
    facts_with(conn, &shared(conn)?, user_id, provider_id)
}

/// [`facts`], with what was read already.
///
/// # Errors
///
/// Database errors.
pub fn facts_with(
    conn: &Conn,
    shared: &Shared,
    user_id: i64,
    provider_id: &str,
) -> Result<Option<Facts>> {
    let Some(user) = super::user_by_id(conn, user_id)? else {
        return Ok(None);
    };
    let Some(provider) = shared
        .providers
        .iter()
        .find(|p| p.public_id == provider_id)
        .cloned()
    else {
        return Ok(None);
    };
    let subject = conn
        .query_row(
            "SELECT subject FROM sso_identities
              WHERE user_id = ?1 AND provider_id = ?2 AND issuer = ?3 AND client_id = ?4",
            params![user_id, provider_id, provider.issuer, provider.client_id],
            |r| r.get(0),
        )
        .optional()?;
    // As in `store::links::MAY_BE_SHOWN`.
    let live = live_provider(conn, user_id)?.is_some();
    // Only of the account that is linked now, under the provider as it is now.
    let sign_in = conn
        .query_row(
            "SELECT s.issuer, s.client_id, s.subject, s.address, s.email_verified, s.problem,
                    s.checked_at, s.signed_in_at, s.next_try_at
               FROM sso_mail_sign_ins s
               JOIN sso_identities i ON i.user_id = s.user_id AND i.provider_id = s.provider_id
                    AND i.issuer = s.issuer AND i.client_id = s.client_id
                    AND i.subject = s.subject
              WHERE s.user_id = ?1 AND s.provider_id = ?2 AND s.issuer = ?3 AND s.client_id = ?4",
            params![user_id, provider_id, provider.issuer, provider.client_id],
            |r| {
                Ok(SignIn {
                    issuer: r.get(0)?,
                    client_id: r.get(1)?,
                    subject: r.get(2)?,
                    address: r.get(3)?,
                    email_verified: r.get(4)?,
                    problem: r.get(5)?,
                    checked_at: r.get(6)?,
                    signed_in_at: r.get(7)?,
                    next_try_at: r.get(8)?,
                })
            },
        )
        .optional()?;
    let other = match shared
        .people
        .get(&mailbox_key(&user.email))
        .and_then(|ids| ids.iter().find(|id| **id != user_id))
    {
        Some(id) => super::user_by_id(conn, *id)?.map(|u| Other {
            public_id: u.public_id,
            name: u.name,
        }),
        None => None,
    };
    let own_links: Vec<(String, String)> = conn.query_map(
        "SELECT email, state FROM mail_account_links
          WHERE user_id = ?1 AND linked_by = 'password'",
        params![user_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let own_link = own_links
        .iter()
        .filter(|(email, _)| same_mailbox_any_form(email, &user.email))
        .map(|(_, state)| state == "linked")
        .max();
    Ok(Some(Facts {
        enabled: shared.enabled,
        connected: connected(conn, user_id)?,
        live,
        user,
        provider,
        sign_in,
        subject,
        other,
        own_link,
    }))
}

/// Records the mailbox with the person's address as connected to them, for the
/// provider account of `facts`. The caller asked [`Facts::allowed`] in the same
/// transaction.
///
/// # Errors
///
/// Database errors.
pub fn connect(
    conn: &Conn,
    facts: &Facts,
    by: ConnectedBy,
    by_name: Option<&str>,
    now: i64,
) -> Result<()> {
    let Some(s) = &facts.sign_in else {
        anyhow::bail!("connecting a mailbox without a sign-in");
    };
    conn.execute(
        "INSERT INTO sso_mailboxes (user_id, provider_id, issuer, client_id, subject, mailbox,
                                    connected_at, connected_by, connected_by_name)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (user_id) DO UPDATE SET
             provider_id = excluded.provider_id, issuer = excluded.issuer,
             client_id = excluded.client_id, subject = excluded.subject,
             mailbox = excluded.mailbox, connected_at = excluded.connected_at,
             connected_by = excluded.connected_by,
             connected_by_name = excluded.connected_by_name,
             disconnected_at = NULL, disconnected_by = NULL, disconnected_by_name = NULL",
        params![
            facts.user.id,
            facts.provider.public_id,
            s.issuer,
            s.client_id,
            s.subject,
            facts.user.email,
            now,
            by.as_str(),
            by_name
        ],
    )?;
    conn.execute(
        "UPDATE sso_mail_sign_ins SET tries = 0, next_try_at = NULL WHERE user_id = ?1",
        params![facts.user.id],
    )?;
    set_problem(conn, facts.user.id, &facts.provider.public_id, None, now)
}

/// Ends the connection of `user_id`: its link is not allowed any more from here
/// on. Returns whether anything changed. An administrator's word also replaces
/// the person's own, so that they cannot connect it again. The caller ends the
/// link itself
/// (`api::link_to_me::end_links_in_tx`).
///
/// # Errors
///
/// Database errors.
pub fn disconnect(
    conn: &Conn,
    user_id: i64,
    by: DisconnectedBy,
    by_name: Option<&str>,
    now: i64,
) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE sso_mailboxes
            SET disconnected_at = ?2, disconnected_by = ?3, disconnected_by_name = ?4
          WHERE user_id = ?1
            AND (disconnected_at IS NULL
                 OR (?3 = 'administrator' AND disconnected_by <> 'administrator'))",
        params![user_id, now, by.as_str(), by_name],
    )? == 1)
}
