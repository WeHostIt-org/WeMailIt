//! Link To Me (design/mockups/link-to-me.html): an administrator opens a
//! Mailcow mailbox in their own WeMailIt without its password. WeMailIt makes
//! an app password for it in Mailcow, checks it and keeps it encrypted; nobody
//! sees it.
//!
//! `POST /admin/mailcow/mailboxes/{address}/link-to-me`, in this order:
//!
//! 1. The gate of every Mailcow change (`mailcow::require_change`: not the
//!    recovery sign-in, a read-write key, changes on), and a fresh Confirm It
//!    Is You that is **used up**: one confirmation links one mailbox (D3).
//! 2. Refused: the administrator's own mailbox (it is linked with its password
//!    under Settings), one already linked, a Mail Server that is not this
//!    Mailcow, a mailbox whose sign-in is blocked or off or without IMAP, and a
//!    person's mailbox without the tick "I am allowed to open this mailbox"
//!    (D5).
//! 3. App passwords left from earlier tries are turned off. The new one is
//!    remembered by name **before** Mailcow is asked, so one whose answer was
//!    lost is found and turned off later. It allows IMAP, SMTP, Sieve and DAV,
//!    not POP3 or `ActiveSync` (D8).
//! 4. The Mail Server must accept it (tried twice: Mailcow may need a moment).
//!    Only then is the mailbox added, or the one linked earlier used again;
//!    until step 5 it is hidden, also when the server stops in between.
//! 5. The link and its audit entry are written in one transaction, only while
//!    the actor is still signed in and an administrator. Any failure turns the app password
//!    off again and keeps nothing.
//!
//! The work runs as its own task: closing the browser does not stop it. The
//! request waits [`ANSWER_WAIT`], then answers `running`.
//!
//! `POST .../unlink-from-me` always works (D12): it hides the mailbox and
//! erases the app password here first, then turns it off in Mailcow if it can.
//! Nothing is deleted in Mailcow or in the mailbox (D11).
//!
//! When an administrator is blocked or stops being one, their links are hidden
//! at once ([`store::links::hidden_accounts`]) and ended by Block Person or by
//! [`tidy`], which also turns off app passwords that are still on (D14).
//!
//! Steps 3 to 5 are the same for every link through an app password, whoever
//! asked for it and whose mail it opens in: [`Job`], with what differs in
//! [`Kind`].
#![allow(clippy::missing_errors_doc)]

use std::collections::HashMap;
use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use utoipa::ToSchema;
use wemailit_core::Secret;

use super::admin::refuse_from_recovery;
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use super::links::{conflict, throttle_hit, OwnerGuard};
use super::mailbox_login::{
    check_mailbox_password_at, current_account_config, forget_password, restore_hidden_account,
    MailboxCheck,
};
use super::mailcow::{
    actor, api_error, audit_detail, current_mailbox, field, mailbox_param, new_app_password,
    require_change, AppProtocol,
};
use crate::mail;
use crate::mailcow::client::{self, AppPassword, MailboxState, Read, Write};
use crate::mailcow::store::KeyAccess;
use crate::mailcow::{self, Actor, Loaded, MailcowError};
use crate::settings::{MailServer, SecretString};
use crate::store::links::{self as slinks, LinkedBy, MailboxAppPassword};
use crate::store::{self, NewAudit, User};
use crate::throttle::Scope;
use crate::AppState;

/// How long after its start the request answers `running` when the link is not
/// made yet (under the server's 30-second request limit, the checks included).
pub(super) const ANSWER_WAIT: Duration = Duration::from_secs(24);
/// How long an app password may be "asked for" before the background treats it
/// as left over.
const ASKED_SECONDS: i64 = 180;
/// The waits before each check of the new app password.
const CHECK_WAITS: [Duration; 2] = [Duration::ZERO, Duration::from_secs(3)];
/// App passwords one housekeeping pass turns off at most.
const TIDY_LIMIT: i64 = 5;
/// Who the audit log names for what the background did.
const BACKGROUND_ACTOR: &str = "WeMailIt";

/// What the app password allows (D8).
const PROTOCOLS: [AppProtocol; 4] = [
    AppProtocol::Imap,
    AppProtocol::Smtp,
    AppProtocol::Dav,
    AppProtocol::Sieve,
];

const LINKED: &str = "mailcow.mailbox.linked_to_me";
const UNLINKED: &str = "mailcow.mailbox.unlinked_from_me";
/// A person's own mailbox, connected through single sign-on, ended.
pub(super) const DISCONNECTED: &str = "mailcow.mailbox.disconnected";

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// How a mailbox stands to the signed-in administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkToMeState {
    /// Not linked to you.
    None,
    /// Your own mailbox, not linked (link it under Settings, Mail Accounts).
    Own,
    /// Your own mailbox, linked with its password.
    OwnLinked,
    /// Being linked to you now.
    Linking,
    /// Linked to you with Link To Me.
    Linked,
    /// Linked to you, but the mail server no longer accepts its app password.
    Stopped,
}

/// Another administrator who linked the mailbox to themselves.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherAdministrator {
    /// Their name.
    pub name: String,
    /// Since when.
    pub linked_at: i64,
}

/// "Your Access" of one mailbox.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkToMeView {
    /// How it stands to you.
    pub state: LinkToMeState,
    /// When you linked it.
    pub linked_at: Option<i64>,
    /// The WeMailIt person whose mailbox it is (their address, or linked by
    /// them with its password); `null` for a shared one. Linking a person's
    /// mailbox needs `allowed: true`.
    pub person_name: Option<String>,
    /// Other administrators who linked it.
    pub others: Vec<OtherAdministrator>,
}

/// `POST /admin/mailcow/mailboxes/{address}/link-to-me`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkToMeInput {
    /// "I am allowed to open this mailbox": required for a person's mailbox.
    #[serde(default)]
    pub allowed: bool,
}

/// How far a link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkToMeResult {
    /// Linked: the mailbox is in your Mail.
    Linked,
    /// Still running; the result shows in the mailbox list and under Changes.
    Running,
}

/// The answer of Link To Me.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkToMeResponse {
    /// How far it is.
    pub result: LinkToMeResult,
}

/// The app password in Mailcow after Unlink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppPasswordAfter {
    /// Off (or no longer there).
    TurnedOff,
    /// Still on, or not known; nobody has it. WeMailIt turns it off later when
    /// Mailcow lets it.
    StillOn,
}

/// The answer of Unlink.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnlinkFromMeResponse {
    /// The app password in Mailcow.
    pub app_password: AppPasswordAfter,
}

/// What [`LinkToMeView`]s are made from, read once for a whole list.
pub(super) struct Access {
    me: i64,
    people: HashMap<String, slinks::MailboxPerson>,
    mine: Vec<String>,
    links: HashMap<String, Vec<slinks::AdministratorLink>>,
    passwords: Vec<i64>,
    linking: Vec<String>,
}

impl Access {
    /// Reads it for the administrator `me`.
    pub(super) fn load(c: &wemailit_sql::Conn, me: &User, now: i64) -> anyhow::Result<Self> {
        let owner = mail::owner_of(&me.public_id)?;
        let mut links: HashMap<String, Vec<slinks::AdministratorLink>> = HashMap::new();
        for l in slinks::administrator_links(c)? {
            links
                .entry(l.mailbox.to_ascii_lowercase())
                .or_default()
                .push(l);
        }
        let mut people = HashMap::new();
        for p in slinks::people_with_mailboxes(c)? {
            // The WeMailIt address comes first and wins.
            people.entry(p.mailbox.to_ascii_lowercase()).or_insert(p);
        }
        Ok(Self {
            me: me.id,
            people,
            mine: slinks::shown_own_mailboxes(c, me.id)?,
            links,
            passwords: store::mail_secret_versions(c, owner.as_str())?
                .into_iter()
                .map(|(a, _)| a)
                .collect(),
            linking: slinks::mailboxes_being_linked(c, me.id, LinkedBy::Administrator, now)?,
        })
    }

    /// The view of `mailbox`.
    pub(super) fn of(&self, mailbox: &str) -> LinkToMeView {
        let key = mailbox.to_ascii_lowercase();
        let person = self.people.get(&key);
        let links = self.links.get(&key).map_or(&[][..], Vec::as_slice);
        let own_link = self.mine.iter().any(|m| m.eq_ignore_ascii_case(mailbox));
        let mine = links.iter().find(|l| l.user_id == self.me);
        let state = if own_link {
            LinkToMeState::OwnLinked
        } else if person.is_some_and(|p| p.user_id == self.me) {
            LinkToMeState::Own
        } else if self.linking.iter().any(|m| m.eq_ignore_ascii_case(mailbox)) {
            LinkToMeState::Linking
        } else {
            match mine {
                Some(l) if self.passwords.contains(&l.account_id) => LinkToMeState::Linked,
                Some(_) => LinkToMeState::Stopped,
                None => LinkToMeState::None,
            }
        };
        LinkToMeView {
            state,
            linked_at: mine.map(|l| l.linked_at),
            person_name: person.map(|p| p.name.clone()),
            others: links
                .iter()
                .filter(|l| l.user_id != self.me)
                .map(|l| OtherAdministrator {
                    name: l.name.clone(),
                    linked_at: l.linked_at,
                })
                .collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// App passwords in Mailcow
// ---------------------------------------------------------------------------

/// The app password's name: "WeMailIt: Avery Dunn 2026-12-23 10:42:07". The
/// time makes it unique. Characters Mailcow would write differently (`<`, `&`,
/// quotes) are left out: WeMailIt finds the app password by this name.
fn app_name(user: &User, now: i64) -> String {
    let name: String = user
        .name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !client::is_format(*c)
                && !matches!(c, '<' | '>' | '&' | '"' | '\'' | '\\')
        })
        .take(80)
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = crate::import::utc_stamp(now);
    format!(
        "WeMailIt: {name} {}-{}-{} {}:{}:{}",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[9..11],
        &s[11..13],
        &s[13..15]
    )
}

async fn list(
    state: &AppState,
    loaded: &Loaded,
    mailbox: &str,
) -> Result<Vec<AppPassword>, MailcowError> {
    let v = mailcow::read(
        state,
        &loaded.target,
        &Read::AppPasswords(mailbox.to_owned()),
    )
    .await?;
    Ok(client::elements(&v)
        .into_iter()
        .filter_map(AppPassword::of)
        .collect())
}

/// What [`turn_off`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Off {
    /// It was on, and is off now.
    Now,
    /// It was off already, or somebody deleted it in Mailcow.
    Already,
    /// Not there, but asked for a moment ago: Mailcow may still be making it.
    /// Looked for again later.
    Later,
    /// Asked for, but it never appeared: not looked for any more.
    NeverFound,
}

impl Off {
    /// Whether it is certain that it does not work any more.
    fn is_off(self) -> bool {
        matches!(self, Self::Now | Self::Already)
    }
}

/// Turns the app password of `row` off in Mailcow and records that in
/// WeMailIt's table. Refused for one made in another Mailcow, and for one that
/// has another name now: it may not be the one WeMailIt made. The caller holds
/// the mailbox's lock.
async fn turn_off(
    state: &AppState,
    loaded: &Loaded,
    row: &MailboxAppPassword,
) -> Result<Off, MailcowError> {
    if row.mailcow != loaded.target.address().origin() {
        return Err(MailcowError::Refused(client::not_accepted(409)));
    }
    let found = list(state, loaded, &row.mailbox)
        .await?
        .into_iter()
        .filter(|a| match row.app_id {
            Some(id) => a.id == id,
            None => a.name == row.app_name,
        })
        // By name: one that is still on before one that is off already.
        .max_by_key(|a| (a.active, a.id));
    let now = state.clock().now();
    let id = row.id;
    let outcome = match found {
        Some(app) if app.active => {
            if !app.name_whole || app.name != row.app_name {
                // The edit must send the name again; never one WeMailIt changed,
                // and never one that is not WeMailIt's.
                return Err(MailcowError::Refused(client::not_accepted(409)));
            }
            let body = json!({
                "items": [app.id],
                "attr": {
                    "username": row.mailbox,
                    "app_name": app.name,
                    "protocols": app.protocols,
                    "active": 0,
                }
            });
            mailcow::write(state, loaded, Write::EditAppPassword, &body).await?;
            Off::Now
        }
        None if row.app_id.is_none() && now < row.created_at + ASKED_SECONDS => {
            let next = row.created_at + ASKED_SECONDS;
            state
                .db()
                .call(move |c| slinks::app_password_ending(c, id, next, now))
                .await?;
            return Ok(Off::Later);
        }
        None if row.app_id.is_none() => Off::NeverFound,
        Some(_) | None => Off::Already,
    };
    state
        .db()
        .call(move |c| slinks::app_password_ended(c, id, now))
        .await?;
    Ok(outcome)
}

/// Records that the app password of `row` was turned off (`failed`: `None`), or
/// why not. `who`: `None` for the background.
async fn audit_turned_off(
    state: &AppState,
    who: Option<Actor>,
    row: &MailboxAppPassword,
    failed: Option<(&'static str, String)>,
) -> anyhow::Result<()> {
    let mut d = json!({ "target": row.mailbox, "name": row.app_name, "result": "done" });
    if let Some((result, reason)) = failed {
        d["result"] = result.into();
        d["reason"] = reason.into();
    }
    let now = state.clock().now();
    state
        .db()
        .call(move |c| audit_by(c, who.as_ref(), "mailcow.app_password.turned_off", d, now))
        .await
}

/// Records `details` as `action` by `who`; `None`: by WeMailIt itself.
pub(super) fn audit_by(
    c: &wemailit_sql::Conn,
    who: Option<&Actor>,
    action: &str,
    details: Value,
    now: i64,
) -> anyhow::Result<()> {
    store::audit(
        c,
        &NewAudit {
            actor_user_id: who.map(|w| w.user_id),
            actor: who.map_or(BACKGROUND_ACTOR, |w| w.email.as_str()),
            action,
            client_ip: who.map(|w| w.client_ip.as_str()),
            details,
        },
        now,
    )
}

/// The audit words for one that never appeared in Mailcow.
fn never_found() -> (&'static str, String) {
    ("failed", "not_found".into())
}

// ---------------------------------------------------------------------------
// Link To Me
// ---------------------------------------------------------------------------

/// One link through an app password (steps 3 to 5 of the module docs), checked by
/// [`Job::new`] and whoever asks for it.
pub(super) struct Job {
    state: AppState,
    loaded: Loaded,
    /// Who asked for it; `None`: WeMailIt by itself.
    who: Option<Actor>,
    ip: std::net::IpAddr,
    /// Whose mail it opens in.
    user: User,
    kind: Kind,
    mailbox: String,
    config: wemailit_core::AccountConfig,
    owner: wemailit_core::OwnerId,
    /// The engine account of an earlier link of this mailbox.
    existing: Option<wemailit_core::Account>,
    /// One change of the person's mailboxes at a time.
    _guard: OwnerGuard,
}

/// What differs between the links through an app password: why the person may
/// have the mailbox.
#[derive(Clone)]
pub(super) enum Kind {
    /// Link To Me: an administrator, for themselves.
    Administrator {
        /// Their session: it must still be there at the end.
        current: Box<CurrentSession>,
        /// Whose mailbox it is.
        person: Option<String>,
    },
    /// The person's own mailbox, because of their single sign-on account.
    SingleSignOn(super::sso_mail::Grant),
    /// A shared mailbox an administrator picked the person for.
    Shared {
        /// Their session: it must still be there at the end.
        current: Box<CurrentSession>,
    },
}

impl Kind {
    fn linked_by(&self) -> LinkedBy {
        match self {
            Self::Administrator { .. } => LinkedBy::Administrator,
            Self::SingleSignOn(_) => LinkedBy::SingleSignOn,
            Self::Shared { .. } => LinkedBy::Shared,
        }
    }

    /// The audit action of the link, made or not.
    fn action(&self) -> &'static str {
        match self {
            Self::Administrator { .. } => LINKED,
            Self::SingleSignOn(_) => super::sso_mail::CONNECTED,
            Self::Shared { .. } => super::shared_mailboxes::ADDED,
        }
    }

    /// The audit details of a link for `user`, without its result.
    fn details(&self, user: &User, mailbox: &str) -> Value {
        match self {
            Self::Administrator { person, .. } => {
                let mut d = json!({ "target": mailbox, "administrator": user.name });
                if let Some(p) = person {
                    d["person"] = p.as_str().into();
                    d["allowed"] = true.into();
                }
                d
            }
            Self::SingleSignOn(grant) => grant.details(user, mailbox),
            Self::Shared { .. } => json!({
                "target": mailbox,
                "person": user.name,
                "personId": user.public_id,
            }),
        }
    }

    /// The refusal when the person has the mailbox already, linked in another
    /// way (`by`).
    fn linked_otherwise(&self, by: LinkedBy) -> Failure {
        match self {
            Self::Administrator { .. } if by == LinkedBy::Shared => Failure::refused(
                "already_linked",
                conflict("You added this shared mailbox under Settings, Mail Accounts already."),
            ),
            Self::Shared { .. } => Failure::refused(
                "already_linked",
                conflict("This mailbox is in your Mail already, linked in another way."),
            ),
            Self::Administrator { .. } => own_mailbox(),
            Self::SingleSignOn(_) => {
                super::sso_mail::not_allowed(store::sso_mail::Refused::LinkedWithPassword)
            }
        }
    }

    /// Whether it is still allowed, inside the transaction that records the
    /// link; writes what belongs to this kind only. Returns the refusal. `made_at`:
    /// the Mailcow the app password was made on.
    fn record(
        &self,
        tx: &wemailit_sql::Conn,
        user: &User,
        mailbox: &str,
        made_at: &str,
        now: i64,
    ) -> anyhow::Result<Option<Failure>> {
        match self {
            Self::Administrator { current, .. } => {
                if store::live_session_passive(tx, &current.token_hash, now)?.is_none() {
                    return Ok(Some(Failure::refused(
                        "signed_out",
                        AppError::unauthenticated(),
                    )));
                }
                if !super::people::actor_still_administrator(tx, current)? {
                    return Ok(Some(Failure::refused(
                        "not_administrator",
                        super::people::no_longer_administrator(),
                    )));
                }
                Ok(None)
            }
            Self::SingleSignOn(grant) => grant.record(tx, user.id, mailbox, now),
            Self::Shared { current } => {
                if store::live_session_passive(tx, &current.token_hash, now)?.is_none() {
                    return Ok(Some(Failure::refused(
                        "signed_out",
                        AppError::unauthenticated(),
                    )));
                }
                super::shared_mailboxes::may_record(tx, user.id, mailbox, made_at)
            }
        }
    }
}

/// The refusal of Link To Me for the administrator's own mailbox.
fn own_mailbox() -> Failure {
    Failure::refused(
        "own_mailbox",
        conflict(
            "This is your own mailbox. Link it with its password under Settings, Mail Accounts.",
        ),
    )
}

/// The refusals before anything is made (step 2 of the module docs).
async fn prepare(
    state: &AppState,
    current: &CurrentSession,
    ip: std::net::IpAddr,
    mailbox: String,
    input: &LinkToMeInput,
    loaded: Loaded,
) -> Result<Job, Failure> {
    let user = current.session.user.clone();
    let owner = mail::owner_of(&user.public_id)?;
    let guard = OwnerGuard::take(state, owner.as_str())?;
    let people = state
        .db()
        .call(|c| slinks::people_with_mailboxes(c))
        .await?;
    if client::same_mailbox_any_form(&mailbox, &user.email) {
        return Err(own_mailbox());
    }
    let person = people
        .iter()
        .find(|p| client::same_mailbox_any_form(&mailbox, &p.mailbox));
    if person.is_some_and(|p| p.user_id == user.id) {
        return Err(own_mailbox());
    }
    if person.is_some() && !input.allowed {
        return Err(Failure::refused(
            "not_ticked_as_allowed",
            field(
                "allowed",
                "required",
                "Tick that you are allowed to open this mailbox.",
            ),
        ));
    }
    let kind = Kind::Administrator {
        current: Box::new(current.clone()),
        person: person.map(|p| p.name.clone()),
    };
    Job::new(
        state,
        loaded,
        (Some(actor(current, ip)), ip),
        (user, owner, guard),
        mailbox,
        kind,
    )
    .await
}

/// The refusals for every kind of link: the Mail Server is this Mailcow, and the
/// mailbox can be opened and is not linked yet.
async fn check_mailbox(
    state: &AppState,
    loaded: &Loaded,
    owner: &wemailit_core::OwnerId,
    mailbox: &str,
    kind: &Kind,
) -> Result<(wemailit_core::AccountConfig, Option<wemailit_core::Account>), Failure> {
    let o = owner.as_str().to_owned();
    let (server, hidden, passwords) = state
        .db()
        .call(move |c| {
            Ok((
                store::mail_server(c)?,
                slinks::hidden_accounts(c, &o)?,
                store::mail_secret_versions(c, &o)?,
            ))
        })
        .await?;
    let server = match server {
        Some(MailServer::Mailcow { host })
            if mailcow::mail_server_host(&host) == loaded.target.address().host() =>
        {
            MailServer::Mailcow { host }
        }
        _ => {
            return Err(Failure::refused(
                "another_mail_server",
                conflict(
                    "The Mail Server under Administration is not this Mailcow, so WeMailIt \
                         could not open the mailbox.",
                ),
            ))
        }
    };
    let found = current_mailbox(state, loaded, mailbox)
        .await
        .map_err(Failure::mailcow)?;
    if found.state != MailboxState::Allowed {
        return Err(Failure::refused(
            "sign_in_blocked",
            conflict(
                "Sign-in is blocked for this mailbox, so WeMailIt could not open it. Allow \
                 sign-in first.",
            ),
        ));
    }
    if found.protocols.imap == Some(false) {
        return Err(Failure::refused(
            "imap_off",
            conflict("IMAP is off for this mailbox under Access By Protocol. Turn it on first."),
        ));
    }
    // Mail sent from it carries the mailbox's name, not the administrator's.
    let name = if found.name.trim().is_empty() {
        mailbox.to_owned()
    } else {
        found.name.trim().to_owned()
    };
    let config = mail::account_config(&server, mailbox, &name);

    let existing = state
        .engine()
        .for_owner(owner.clone())
        .accounts()
        .await
        .map_err(|e| Failure::from(super::mail::mail_error(&e)))?
        .into_iter()
        .find(|a| {
            client::same_mailbox_any_form(&a.config.email, mailbox)
                && a.config.imap.host.eq_ignore_ascii_case(&config.imap.host)
        });
    if let Some(a) = &existing {
        let (o, id) = (owner.as_str().to_owned(), a.id.0);
        let linked_by = state
            .db()
            .call(move |c| slinks::account_link(c, &o, id))
            .await?
            .map_or(LinkedBy::Password, |l| l.linked_by);
        if !hidden.contains(&id) {
            if linked_by != kind.linked_by() {
                return Err(kind.linked_otherwise(linked_by));
            }
            if passwords.iter().any(|(p, _)| *p == id) {
                return Err(Failure::refused(
                    "already_linked",
                    conflict("This mailbox is already linked to you."),
                ));
            }
        }
    }
    Ok((config, existing))
}

/// Why a link failed: the answer, and what the audit entry says.
pub(super) struct Failure {
    /// The answer.
    pub error: AppError,
    /// `refused` or `failed`.
    pub result: &'static str,
    /// The reason class.
    pub reason: Box<str>,
    /// Mailcow made an app password for it, or may have.
    pub made: bool,
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        let (result, reason) = match &error {
            AppError::Api { body, .. } => (
                "refused",
                serde_json::to_value(body.code)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
            ),
            AppError::Internal(_) => ("failed", "database".to_owned()),
        };
        Self {
            error,
            result,
            reason: reason.into(),
            made: false,
        }
    }
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::internal(e)
    }
}

impl Failure {
    pub(super) fn refused(reason: &str, error: AppError) -> Self {
        Self {
            error,
            result: "refused",
            reason: reason.into(),
            made: false,
        }
    }

    fn mailcow(e: MailcowError) -> Self {
        let (result, reason) = e.audit();
        Self {
            error: api_error(e),
            result,
            reason: reason.into(),
            made: false,
        }
    }

    fn internal(e: anyhow::Error) -> Self {
        Self {
            error: AppError::Internal(e),
            result: "failed",
            reason: "database".into(),
            made: false,
        }
    }

    fn not_accepted() -> Self {
        Self {
            error: AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::MailAuthenticationFailed,
                "Mailcow made the app password, but the mail server did not accept it. Nothing \
                 was kept. Mailcow may need a minute before a new app password works.",
            ),
            result: "failed",
            reason: "not_accepted".into(),
            made: true,
        }
    }

    fn mail_server() -> Self {
        Self {
            error: AppError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::MailServerUnavailable,
                "The mail server could not be reached. Nothing was kept. Try again in a few \
                 minutes.",
            ),
            result: "failed",
            reason: "mail_server_unavailable".into(),
            made: true,
        }
    }
}

impl Job {
    /// Checks the mailbox. `by`: who asked, and from where. `person`: whose mail
    /// it opens in, with the guard of their mailboxes.
    pub(super) async fn new(
        state: &AppState,
        loaded: Loaded,
        by: (Option<Actor>, std::net::IpAddr),
        person: (User, wemailit_core::OwnerId, OwnerGuard),
        mailbox: String,
        kind: Kind,
    ) -> Result<Self, Failure> {
        let ((who, ip), (user, owner, guard)) = (by, person);
        let (config, existing) = check_mailbox(state, &loaded, &owner, &mailbox, &kind).await?;
        Ok(Self {
            state: state.clone(),
            loaded,
            who,
            ip,
            user,
            kind,
            mailbox,
            config,
            owner,
            existing,
            _guard: guard,
        })
    }

    /// Links, or records why not.
    pub(super) async fn run(self) -> Result<(), Failure> {
        let mut made = None;
        // Kept until a failed link's app password is off again.
        let mut lock = None;
        let result = self.link(&mut made, &mut lock).await;
        // The new mailbox is read, or its accounts are looked at again.
        self.state.stop_background_sync_of(&self.user.public_id);
        let Err(mut f) = result else {
            return Ok(());
        };
        f.made |= made.is_some();
        let off = match made {
            Some(row) => self.undo(row).await,
            None => None,
        };
        drop(lock);
        let mut d = self.kind.details(&self.user, &self.mailbox);
        d["result"] = f.result.into();
        d["reason"] = (*f.reason).into();
        if let Some(off) = off {
            d["appPassword"] = if off { "turned_off" } else { "still_on" }.into();
        }
        let (who, action) = (self.who.clone(), self.kind.action());
        let now = self.state.clock().now();
        if let Err(e) = self
            .state
            .db()
            .call(move |c| audit_by(c, who.as_ref(), action, d, now))
            .await
        {
            tracing::error!(error = %e, "a failed mailbox link could not be recorded");
        }
        Err(f)
    }

    /// Turns the app password just made off again. `Some(true)`: it is off.
    async fn undo(&self, id: i64) -> Option<bool> {
        let now = self.state.clock().now();
        let (uid, mailbox) = (self.user.id, self.mailbox.clone());
        let row = self
            .state
            .db()
            .call(move |c| {
                slinks::app_password_ending(c, id, now, now)?;
                Ok(slinks::open_app_passwords(c, uid, &mailbox)?
                    .into_iter()
                    .find(|r| r.id == id))
            })
            .await;
        match row {
            Ok(Some(row)) => match turn_off(&self.state, &self.loaded, &row).await {
                Ok(off) => Some(off.is_off()),
                Err(e) => {
                    tracing::warn!(
                        reason = e.audit().1,
                        "an app password is still to be turned off"
                    );
                    Some(false)
                }
            },
            Ok(None) => None,
            Err(e) => {
                tracing::error!(error = %e, "an app password could not be marked as left over");
                Some(false)
            }
        }
    }

    /// Turns off what an earlier try or link left on.
    async fn turn_off_earlier(&self) -> Result<(), Failure> {
        let state = &self.state;
        let (uid, mailbox) = (self.user.id, self.mailbox.clone());
        let earlier = state
            .db()
            .call(move |c| slinks::open_app_passwords(c, uid, &mailbox))
            .await
            .map_err(Failure::internal)?;
        for row in &earlier {
            match turn_off(state, &self.loaded, row).await {
                Ok(_) => {}
                // Mailcow will not change that one; the new one is separate.
                Err(MailcowError::Refused(_)) => {
                    let (id, now) = (row.id, state.clock().now());
                    state
                        .db()
                        .call(move |c| slinks::app_password_ending(c, id, now + 3600, now))
                        .await
                        .map_err(Failure::internal)?;
                }
                Err(e) => return Err(Failure::mailcow(e)),
            }
        }
        Ok(())
    }

    /// Steps 3 to 5 of the module docs. `made` is the row of an app password
    /// that may be on in Mailcow and must be turned off after a failure; `lock`
    /// takes the mailbox's lock.
    async fn link(
        &self,
        made: &mut Option<i64>,
        lock: &mut Option<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<(), Failure> {
        let state = &self.state;
        let until = tokio::time::Instant::now() + crate::mailcow_control::MAILBOX_LOCK_WAIT;
        *lock = state
            .mailcow()
            .lock_mailbox_until(&self.mailbox, until)
            .await;
        if lock.is_none() {
            return Err(Failure::refused(
                "busy",
                conflict("This mailbox is being changed right now. Try again in a moment."),
            ));
        }

        self.turn_off_earlier().await?;

        // The new one, remembered before Mailcow is asked.
        let now = state.clock().now();
        let name = app_name(&self.user, now);
        let (uid, mailbox, n) = (self.user.id, self.mailbox.clone(), name.clone());
        let at = self.loaded.target.address().origin();
        let by = self.kind.linked_by();
        let row = state
            .db()
            .call(move |c| {
                slinks::insert_app_password(c, uid, by, &mailbox, &at, &n, now + ASKED_SECONDS, now)
            })
            .await
            .map_err(Failure::internal)?;
        let password = new_app_password().map_err(Failure::internal)?;
        let body = json!({
            "username": self.mailbox,
            "app_name": name,
            "app_passwd": password.as_str(),
            "app_passwd2": password.as_str(),
            "protocols": PROTOCOLS.iter().map(|p| p.field()).collect::<Vec<_>>(),
            "active": 1,
        });
        let asked = mailcow::write(state, &self.loaded, Write::AddAppPassword, &body).await;
        drop(body);
        match asked {
            Ok(()) => *made = Some(row),
            // It may be there: the background looks for it by name, and so
            // does the next try.
            Err(e @ (MailcowError::OutcomeUnknown | MailcowError::Database(_))) => {
                let _ = state
                    .db()
                    .call(move |c| slinks::app_password_ending(c, row, now + ASKED_SECONDS, now))
                    .await;
                let mut f = Failure::mailcow(e);
                f.made = true;
                return Err(f);
            }
            Err(e) => {
                // Certainly not made.
                let _ = state
                    .db()
                    .call(move |c| slinks::app_password_ended(c, row, now))
                    .await;
                return Err(Failure::mailcow(e));
            }
        }
        let app_id = list(state, &self.loaded, &self.mailbox)
            .await
            .map_err(Failure::mailcow)?
            .into_iter()
            // The newest, should an older one have the same name.
            .filter(|a| a.name == name)
            .max_by_key(|a| a.id)
            .map(|a| a.id)
            .ok_or_else(|| Failure::mailcow(MailcowError::NotFound))?;

        self.check(&SecretString::new(password.as_str().to_owned()))
            .await?;
        let account = self
            .store(Secret::new(password.as_str().to_owned()))
            .await?;
        let recorded = self.record(row, app_id, account).await;
        if recorded.is_err() {
            let handle = state.engine().for_owner(self.owner.clone());
            if self.existing.is_some() {
                forget_password(&handle, account).await;
            } else if let Err(e) = handle.remove_account(account).await {
                tracing::error!(
                    code = e.code.as_str(),
                    "could not take back a mailbox just added"
                );
                forget_password(&handle, account).await;
            }
        }
        recorded
    }

    /// The Mail Server accepts the new app password.
    async fn check(&self, password: &SecretString) -> Result<(), Failure> {
        let mut last = Failure::mail_server();
        for wait in CHECK_WAITS {
            tokio::time::sleep(wait).await;
            last = match check_mailbox_password_at(
                &self.state,
                self.ip,
                &self.config.imap,
                &self.mailbox,
                password,
            )
            .await
            {
                MailboxCheck::Accepted => return Ok(()),
                MailboxCheck::Rejected => Failure::not_accepted(),
                MailboxCheck::Busy | MailboxCheck::Unavailable => Failure::mail_server(),
            };
        }
        Err(last)
    }

    /// Adds the mailbox to the person's mail, or gives the one linked
    /// earlier the new app password (its downloaded mail is shown again).
    async fn store(&self, secret: Secret) -> Result<wemailit_core::AccountId, Failure> {
        let state = &self.state;
        let Some(config) = current_account_config(
            state,
            &self.config,
            &self.config.email,
            &self.config.display_name,
        )
        .await
        else {
            return Err(Failure::mail_server());
        };
        if let Some(a) = &self.existing {
            return restore_hidden_account(state, &self.owner, a, &config, secret)
                .await
                .map_err(|_| Failure::mail_server());
        }
        let handle = state
            .engine()
            .for_owner(self.owner.clone())
            .restricted_to_imap(&config.imap.fingerprint());
        let handle = if matches!(self.kind, Kind::Shared { .. }) {
            // As many as an administrator gives them (add-another-mailbox.html, D1).
            handle.with_more_accounts(u32::MAX)
        } else {
            super::shared_mailboxes::make_room(state, self.user.id, handle).await
        };
        // Hidden from before it is there until `record` shows it, so a server
        // that stops in between leaves nothing that looks linked.
        let (db, clock) = (state.db().clone(), state.clock().clone());
        let (owner, user) = (self.owner.as_str().to_owned(), self.user.clone());
        let (mailbox, by) = (self.mailbox.clone(), self.kind.linked_by());
        handle
            .before_account_added(move |id| {
                let now = clock.now();
                db.call_sync(|c| {
                    slinks::mark_being_linked(c, &owner, id.0, &user, &mailbox, by, now)
                })
                .map_err(|e| {
                    tracing::error!(error = %e, "a mailbox being linked could not be recorded");
                    wemailit_core::Error::Internal("the link could not be recorded".into())
                })
            })
            .add_account(config, secret)
            .await
            .map(|a| a.id)
            .map_err(|e| match e.code {
                wemailit_core::ErrorCode::AuthenticationFailed => Failure::not_accepted(),
                _ => Failure::mail_server(),
            })
    }

    /// The link and its audit entry, only while it is still allowed
    /// ([`Kind::record`]) and the app password was not given up meanwhile.
    async fn record(
        &self,
        row: i64,
        app_id: i64,
        account: wemailit_core::AccountId,
    ) -> Result<(), Failure> {
        let now = self.state.clock().now();
        let (user, kind, who) = (self.user.clone(), self.kind.clone(), self.who.clone());
        let (owner, mailbox) = (self.owner.as_str().to_owned(), self.mailbox.clone());
        let made_at = self.loaded.target.address().origin();
        let mut details = self.kind.details(&self.user, &self.mailbox);
        details["result"] = "done".into();
        let refused = self
            .state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                if let Some(refused) = kind.record(&tx, &user, &mailbox, &made_at, now)? {
                    return Ok(Some(refused));
                }
                if !slinks::app_password_in_use(&tx, row, app_id, now)? {
                    return Ok(Some(Failure::refused(
                        "given_up",
                        conflict("This mailbox could not be linked in time. Try again."),
                    )));
                }
                let by = kind.linked_by();
                slinks::mark_linked_by(&tx, &owner, account.0, &user, &mailbox, by, now)?;
                audit_by(&tx, who.as_ref(), kind.action(), details, now)?;
                tx.commit()?;
                Ok(None)
            })
            .await
            .map_err(Failure::internal)?;
        refused.map_or(Ok(()), Err)
    }
}

/// Link To Me: opens a mailbox in the signed-in administrator's own WeMailIt
/// through an app password WeMailIt makes in Mailcow. The app password is never
/// shown. Every link needs its own "Confirm It Is You". See the module docs.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/link-to-me",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = LinkToMeInput,
    responses(
        (status = 200, description = "Linked, or still running", body = LinkToMeResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required` (for every link)", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict` (your own mailbox, already linked, sign-in blocked, IMAP off, the Mail Server is not this Mailcow, or another change runs), `mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` (`allowed`: `required`, for a person's mailbox), `mailcow_refused`, or `mail_authentication_failed`: the mail server did not accept the new app password, which was turned off again", body = ApiError),
        (status = 429, description = "`rate_limited` or `mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`, `mailcow_outcome_unknown` or `mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn link_to_me(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<LinkToMeInput>,
) -> ApiResult<Json<LinkToMeResponse>> {
    let answer_by = tokio::time::Instant::now() + ANSWER_WAIT;
    let mailbox = mailbox_param(&address)?;
    let loaded = require_change(&state, &current, ip).await?;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    throttle_hit(&state, Scope::MailboxLinkRequests, &current.session.user)?;
    let job = match prepare(&state, &current, ip, mailbox.clone(), &input, loaded).await {
        Ok(job) => job,
        // Refused links are recorded too.
        Err(f) => {
            let who = actor(&current, ip);
            let d = json!({
                "target": mailbox,
                "administrator": current.session.user.name,
                "result": f.result,
                "reason": f.reason,
            });
            state
                .db()
                .call(move |c| audit_detail(c, &who, LINKED, d, now))
                .await?;
            return Err(f.error);
        }
    };
    // One confirmation, one link (D3): requests sent together cannot share it.
    let hash = current.token_hash;
    if !state
        .db()
        .call(move |c| store::use_up_proof(c, &hash, now))
        .await?
    {
        return Err(AppError::confirm_required());
    }
    let task = state.mailcow_change_tasks().spawn(job.run());
    let result = match tokio::time::timeout_at(answer_by, task).await {
        Ok(Ok(done)) => {
            done.map_err(|f| f.error)?;
            LinkToMeResult::Linked
        }
        Ok(Err(e)) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "the Link To Me task failed: {e}"
            )))
        }
        Err(_) => LinkToMeResult::Running,
    };
    Ok(Json(LinkToMeResponse { result }))
}

// ---------------------------------------------------------------------------
// Unlink
// ---------------------------------------------------------------------------

/// The saved connection, when WeMailIt may change things in Mailcow now.
async fn may_change(state: &AppState) -> Option<Loaded> {
    changeable(state).await.ok()
}

/// The saved connection, or why WeMailIt may not change things in Mailcow now.
pub(super) async fn changeable(state: &AppState) -> Result<Loaded, MailcowError> {
    let loaded = mailcow::load(state, false).await?;
    if loaded.control.key_access != KeyAccess::ReadWrite {
        return Err(MailcowError::ReadOnlyKey);
    }
    if !loaded.control.changes_allowed {
        return Err(MailcowError::ChangesOff);
    }
    Ok(loaded)
}

/// Unlink's second half: turns the app passwords `rows` of `mailbox` off in
/// Mailcow, if it may, and records each. Returns whether all are off now.
pub(super) async fn turn_off_unlinked(
    state: AppState,
    who: Actor,
    mailbox: String,
    rows: Vec<MailboxAppPassword>,
) -> anyhow::Result<bool> {
    let Some(loaded) = may_change(&state).await else {
        return Ok(false);
    };
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    let Some(_lock) = state.mailcow().lock_mailbox_until(&mailbox, until).await else {
        return Ok(false);
    };
    let mut off = true;
    for row in &rows {
        let failed = match turn_off(&state, &loaded, row).await {
            Ok(Off::Now) => None,
            Ok(Off::Already) => continue,
            Ok(Off::Later) => {
                off = false;
                continue;
            }
            Ok(Off::NeverFound) => Some(never_found()),
            Err(e) => Some(e.audit()),
        };
        off &= failed.is_none();
        audit_turned_off(&state, Some(who.clone()), row, failed).await?;
    }
    Ok(off)
}

/// Unlink: takes a mailbox linked with Link To Me out of your Mail. Always
/// works here: the mailbox is hidden and WeMailIt's copy of the app password
/// erased. The app password is turned off in Mailcow when changes are allowed
/// and Mailcow answers. No mail is deleted; linking again shows it again.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/unlink-from-me",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    responses(
        (status = 200, description = "Unlinked", body = UnlinkFromMeResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: not linked to you with Link To Me", body = ApiError),
        (status = 409, description = "`conflict`: another change of your mailboxes runs", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn unlink_from_me(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
) -> ApiResult<Json<UnlinkFromMeResponse>> {
    let answer_by = tokio::time::Instant::now() + ANSWER_WAIT;
    refuse_from_recovery(&current, "Mailcow")?;
    let mailbox = mailbox_param(&address)?;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let owner = mail::owner_of(&user.public_id)?;
    let _guard = OwnerGuard::take(&state, owner.as_str())?;

    // Here first: hidden, erased and recorded in one transaction. What happens
    // in Mailcow afterwards is recorded by itself.
    let who = actor(&current, ip);
    let by = who.clone();
    let (u, o, m) = (user.clone(), owner.as_str().to_owned(), mailbox.clone());
    let done = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let mine: Vec<_> = slinks::administrator_links(&tx)?
                .into_iter()
                .filter(|l| l.user_id == u.id && client::same_mailbox(&l.mailbox, &m))
                .collect();
            if mine.is_empty() {
                return Ok(None);
            }
            for l in &mine {
                slinks::mark_unlinked(&tx, &o, l.account_id, &u, &l.mailbox, now)?;
                store::delete_mail_account_secrets(&tx, &o, l.account_id)?;
            }
            // Not the one of a shared mailbox the person added, or their own.
            let mut rows = slinks::open_app_passwords(&tx, u.id, &m)?;
            rows.retain(|r| r.linked_by == LinkedBy::Administrator);
            for r in &rows {
                slinks::app_password_ending(&tx, r.id, now, now)?;
            }
            let person = slinks::people_with_mailboxes(&tx)?
                .into_iter()
                .find(|p| client::same_mailbox(&p.mailbox, &m))
                .map(|p| p.name);
            let mut d = json!({
                "target": m,
                "result": "done",
                "administrator": u.name,
                "appPassword": "still_on",
            });
            if let Some(p) = person {
                d["person"] = p.into();
            }
            audit_detail(&tx, &by, UNLINKED, d, now)?;
            tx.commit()?;
            Ok(Some((mine, rows)))
        })
        .await?;
    let Some((mine, rows)) = done else {
        return Err(AppError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "This mailbox is not linked to you.",
        ));
    };
    state.stop_background_sync_of(&user.public_id);
    // The engine's own copy, if it holds one, and any password stored meanwhile.
    let handle = state.engine().for_owner(owner);
    for l in &mine {
        forget_password(&handle, wemailit_core::AccountId(l.account_id)).await;
    }

    // Then in Mailcow, in a task: recorded whatever happens to the request.
    let task =
        state
            .mailcow_change_tasks()
            .spawn(turn_off_unlinked(state.clone(), who, mailbox, rows));
    let off = match tokio::time::timeout_at(answer_by, task).await {
        Ok(Ok(off)) => off?,
        Ok(Err(e)) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "the Unlink task failed: {e}"
            )))
        }
        Err(_) => false,
    };
    Ok(Json(UnlinkFromMeResponse {
        app_password: if off {
            AppPasswordAfter::TurnedOff
        } else {
            AppPasswordAfter::StillOn
        },
    }))
}

// ---------------------------------------------------------------------------
// Links that end by themselves (D14), and app passwords still on
// ---------------------------------------------------------------------------

/// Ends every link of `user_id` through an app password that is not allowed any
/// more, inside the caller's transaction: hidden, its stored password erased, its
/// app password waiting for [`tidy`]. Records one entry for each, with
/// `why` (`None`: by itself). Returns how many.
pub(crate) fn end_links_in_tx(
    tx: &wemailit_sql::Conn,
    who: Option<&Actor>,
    user_id: i64,
    why: Option<&str>,
    now: i64,
) -> anyhow::Result<usize> {
    let Some(user) = store::user_by_id(tx, user_id)? else {
        return Ok(0);
    };
    let owner = mail::owner_of(&user.public_id)?;
    let ended = slinks::end_links_not_allowed(tx, user_id, now)?;
    for link in &ended {
        store::delete_mail_account_secrets(tx, owner.as_str(), link.account_id)?;
        let mut d = json!({
            "target": link.mailbox,
            "result": "done",
            "appPassword": "still_on",
        });
        let action = match link.linked_by {
            LinkedBy::Administrator => {
                d["administrator"] = user.name.as_str().into();
                d["why"] = why.unwrap_or("not_administrator").into();
                UNLINKED
            }
            LinkedBy::Shared => {
                d["person"] = user.name.as_str().into();
                d["personId"] = user.public_id.as_str().into();
                d["why"] = why.unwrap_or("not_picked").into();
                super::shared_mailboxes::UNLINKED
            }
            LinkedBy::SingleSignOn | LinkedBy::Password => {
                // Ended with the sign-in, unless somebody disconnected it.
                let ended = store::sso_mail::DisconnectedBy::Ended;
                store::sso_mail::disconnect(tx, user_id, ended, None, now)?;
                d["person"] = user.name.as_str().into();
                d["why"] = why.unwrap_or("sign_in_ended").into();
                DISCONNECTED
            }
        };
        audit_by(tx, who, action, d, now)?;
    }
    Ok(ended.len())
}

/// One background pass: ends the links that are not allowed any more (the person
/// is blocked, or no longer an administrator, or lost their provider account),
/// then turns off app passwords WeMailIt no longer uses, when
/// changes are allowed. Each failure waits longer before the next try.
pub(crate) async fn tidy(state: &AppState) -> anyhow::Result<()> {
    let now = state.clock().now();
    let people = state
        .db()
        .call(|c| slinks::people_whose_links_end(c))
        .await?;
    for (user_id, public_id) in people {
        state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                end_links_in_tx(&tx, None, user_id, None, now)?;
                Ok(tx.commit()?)
            })
            .await?;
        state.stop_background_sync_of(&public_id);
    }

    let Some(loaded) = may_change(state).await else {
        return Ok(());
    };
    let at = loaded.target.address().origin();
    let a = at.clone();
    let rows = state
        .db()
        .call(move |c| slinks::app_passwords_to_end(c, &a, now, TIDY_LIMIT))
        .await?;
    for row in rows {
        let until = tokio::time::Instant::now() + Duration::from_secs(2);
        let Some(_lock) = state
            .mailcow()
            .lock_mailbox_until(&row.mailbox, until)
            .await
        else {
            continue;
        };
        // Again, now that nothing else changes this mailbox: a link that ran
        // may have put it to use, or turned it off.
        let (uid, mailbox, id) = (row.user_id, row.mailbox.clone(), row.id);
        let by = row.linked_by;
        let a = at.clone();
        let still = state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                let row = slinks::app_passwords_to_end(&tx, &a, now, i64::MAX)?
                    .into_iter()
                    .find(|r| r.id == id);
                // Never put to use: its link was cut off, maybe after the
                // hidden mailbox got the password.
                if row.as_ref().is_some_and(|r| r.app_id.is_none()) {
                    for (owner, account) in
                        slinks::hidden_accounts_linked_by(&tx, uid, &mailbox, by)?
                    {
                        store::delete_mail_account_secrets(&tx, &owner, account)?;
                    }
                }
                tx.commit()?;
                Ok(row)
            })
            .await?;
        let Some(row) = still else { continue };
        let (failed, stop) = match turn_off(state, &loaded, &row).await {
            Ok(Off::Already | Off::Later) => continue,
            Ok(Off::Now) => (None, false),
            // Given up: always recorded.
            Ok(Off::NeverFound) => {
                audit_turned_off(state, None, &row, Some(never_found())).await?;
                continue;
            }
            Err(e) => {
                let wait = 60_i64 << row.attempts.clamp(0, 8);
                state
                    .db()
                    .call(move |c| slinks::app_password_ending(c, id, now + wait, now))
                    .await?;
                let stop = !matches!(e, MailcowError::Refused(_) | MailcowError::NotFound);
                (Some(e.audit()), stop)
            }
        };
        // The first failure is recorded, not every repeat.
        if failed.is_none() || row.attempts == 0 {
            audit_turned_off(state, None, &row, failed).await?;
        }
        if stop {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_password_allows_reading_and_sending_only() {
        let fields: Vec<_> = PROTOCOLS.iter().map(|p| p.field()).collect();
        assert_eq!(
            fields,
            ["imap_access", "smtp_access", "dav_access", "sieve_access"]
        );
    }
}
