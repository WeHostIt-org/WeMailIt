//! Mail for people who sign in with single sign-on
//! (design/mockups/single-sign-on-mail.html): the Mailcow mailbox with a
//! person's address is connected to them without its password, through an app
//! password as in [`super::link_to_me`].
//!
//! Who may get which mailbox is decided in one place,
//! [`store::sso_mail::Facts::allowed`]: before Mailcow is asked, and again in the
//! transaction that records the connection. In short: only the mailbox whose
//! address is exactly the person's WeMailIt address **and** the one their
//! provider account sent at its last sign-in; never one that is another
//! person's; never another one later; and only when the provider is set to
//! Automatically, or an administrator connects it.
//!
//! - `GET /account/single-sign-on-mailbox`: how it stands, for the person. Never
//!   why in detail, and never whether a mailbox exists at another address.
//! - `POST .../check`: what the Mail page sends while there is no mail. Looks in
//!   Mailcow, and connects when the provider is set to Automatically.
//! - `POST .../connect`: Connect Mailbox and Connect Again, for a mailbox that
//!   was connected to them before.
//! - `POST .../disconnect`.
//! - `POST /admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/connect`
//!   and `/disconnect`: an administrator, for a person.
//!
//! A connection is hidden at once when the person is blocked or their provider
//! account is not linked any more (`store::links`), and ended by
//! [`super::link_to_me::tidy`].
#![allow(clippy::missing_errors_doc)]

use std::net::IpAddr;
use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};
use utoipa::ToSchema;

use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::ClientIp;
use super::link_to_me::{self, Failure, Job, Kind};
use super::links::{conflict, throttle_hit, OwnerGuard};
use super::mailbox_login::forget_password;
use super::mailcow::{actor, current_mailbox, require_change};
use super::sso_admin::SingleSignOnAdminResponse;
use crate::mail;
use crate::mailcow::client::MailboxState;
use crate::mailcow::{self, Actor};
use crate::settings::{MailAccess, MailServer};
use crate::store::links::{self as slinks, LinkedBy};
use crate::store::sso_mail::{self as smail, ConnectedBy, DisconnectedBy, Facts, Refused};
use crate::store::{self, SessionKind, User};
use crate::throttle::Scope;
use crate::AppState;

/// How long a request waits for a connection before it answers `connecting`.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
/// How long the answer of the last look in Mailcow counts, for looks nobody
/// pressed a button for.
const LOOK_AGAIN_SECONDS: i64 = 45;

pub(super) const CONNECTED: &str = "mailcow.mailbox.connected";

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// How the mailbox of a person who signs in with single sign-on stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SsoMailState {
    /// Nothing to say: they do not sign in with single sign-on, or they linked
    /// the mailbox with its password.
    None,
    /// Not looked at yet: known after their next look at Mail.
    NotChecked,
    /// Known after their next sign-in through the provider.
    SignInAgain,
    /// Being connected now.
    Connecting,
    /// Connected.
    Connected,
    /// Connected, but the mail server no longer accepts the app password.
    Stopped,
    /// An administrator has to connect it, or to let WeMailIt change things in
    /// Mailcow.
    Waiting,
    /// The provider's setting is Off.
    Off,
    /// No mailbox with their address, or their provider account sent another one.
    NoMailbox,
    /// The address is somebody else's, or it was connected for another account.
    NotConnected,
    /// Sign-in or IMAP is off for the mailbox in Mailcow.
    Blocked,
    /// Mailcow or the mail server did not answer, or refused.
    Unavailable,
    /// Disconnected by the person or an administrator.
    Disconnected,
}

/// "Your mailbox" for a person who signs in with single sign-on.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoMailView {
    /// How it stands.
    pub state: SsoMailState,
    /// The mailbox: the connected one, or the one with the person's address.
    pub address: String,
    /// The provider's button name, for example "Authentik".
    pub provider_name: Option<String>,
    /// When it was connected.
    pub connected_at: Option<i64>,
    /// When it was disconnected.
    pub disconnected_at: Option<i64>,
    /// The person disconnected it themselves.
    pub disconnected_by_you: bool,
    /// Connect Mailbox or Connect Again works.
    pub can_connect: bool,
}

/// The Mail column of the Single Sign-On page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoPersonMail {
    /// How it stands.
    pub state: SsoMailState,
    /// Why, as a reason class, when it is not connected.
    pub reason: Option<String>,
    /// The mailbox.
    pub mailbox: String,
    /// When it was connected or disconnected.
    pub at: Option<i64>,
    /// `automatic`, `administrator`, `person`, or `ended`: who connected or
    /// disconnected it.
    pub by: Option<String>,
    /// The administrator who did.
    pub by_name: Option<String>,
    /// The person whose mailbox it is instead.
    pub other: Option<SsoMailOther>,
    /// The provider marked the address as verified.
    pub address_verified: bool,
    /// Connect Mailbox works, as far as is known here.
    pub can_connect: bool,
}

/// Another WeMailIt person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoMailOther {
    /// Person id.
    pub id: String,
    /// Name.
    pub name: String,
}

/// Whether WeMailIt can connect mailboxes now, for the Single Sign-On page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SsoMailcow {
    /// Yes.
    Ready,
    /// The mail server is not a connected Mailcow.
    NotMailcow,
    /// Mailcow is connected with a read-only key.
    ReadOnlyKey,
    /// Changes in Mailcow are off.
    ChangesOff,
}

/// Reads [`SsoMailcow`].
pub(super) fn mailcow_status(c: &wemailit_sql::Conn) -> anyhow::Result<SsoMailcow> {
    use crate::mailcow::store::KeyAccess;
    let Some(control) = mailcow::store::control(c)? else {
        return Ok(SsoMailcow::NotMailcow);
    };
    let host = client_host(&control.address);
    let same = matches!(
        store::mail_server(c)?,
        Some(MailServer::Mailcow { host: h })
            if Some(mailcow::mail_server_host(&h).clone()) == host
    );
    Ok(if !same {
        SsoMailcow::NotMailcow
    } else if control.key_access != KeyAccess::ReadWrite {
        SsoMailcow::ReadOnlyKey
    } else if !control.changes_allowed {
        SsoMailcow::ChangesOff
    } else {
        SsoMailcow::Ready
    })
}

fn client_host(address: &str) -> Option<String> {
    mailcow::http::Address::parse(address)
        .ok()
        .map(|a| a.host().to_string())
}

// ---------------------------------------------------------------------------
// How it stands
// ---------------------------------------------------------------------------

/// How the person's own link stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkNow {
    /// Being made.
    Connecting,
    /// Shown, with its app password.
    Working,
    /// Shown, but without a usable app password.
    Stopped,
    /// None.
    Nothing,
}

fn link_now(c: &wemailit_sql::Conn, f: &Facts, now: i64) -> anyhow::Result<LinkNow> {
    let by = LinkedBy::SingleSignOn;
    if !slinks::mailboxes_being_linked(c, f.user.id, by, now)?.is_empty() {
        return Ok(LinkNow::Connecting);
    }
    if !f.is_connected() {
        return Ok(LinkNow::Nothing);
    }
    let accounts = slinks::accounts_linked_by(c, f.user.id, by)?;
    if accounts.is_empty() {
        return Ok(LinkNow::Nothing);
    }
    let owner = mail::owner_of(&f.user.public_id)?;
    let working = store::mail_secret_versions(c, owner.as_str())?
        .iter()
        .any(|(id, _)| accounts.contains(id));
    Ok(if working {
        LinkNow::Working
    } else {
        LinkNow::Stopped
    })
}

/// The state, and the reason class when it is not connected.
fn state_of(f: &Facts, link: LinkNow) -> (SsoMailState, Option<String>) {
    use SsoMailState as S;
    if f.own_link == Some(true) {
        return (S::None, None);
    }
    match link {
        LinkNow::Connecting => return (S::Connecting, None),
        LinkNow::Working => return (S::Connected, None),
        LinkNow::Stopped => return (S::Stopped, None),
        LinkNow::Nothing => {}
    }
    let problem = f.sign_in.as_ref().and_then(|s| s.problem.clone());
    let looked = f.sign_in.as_ref().is_some_and(|s| s.checked_at.is_some());
    let refused = f.allowed(ConnectedBy::Automatic).err();
    let state = match refused {
        Some(Refused::NotSignedIn) => S::NotChecked,
        Some(Refused::SignInAgain) => S::SignInAgain,
        Some(Refused::Off | Refused::SingleSignOnOff) => S::Off,
        Some(Refused::AddressDiffers) => S::NoMailbox,
        Some(Refused::BelongsToOther | Refused::ConnectedElsewhere) => S::NotConnected,
        Some(Refused::DisconnectedByPerson | Refused::DisconnectedByAdministrator) => {
            S::Disconnected
        }
        Some(Refused::LinkedWithPassword) => S::None,
        None | Some(Refused::AskAnAdministrator) => {
            return match problem.as_deref().filter(|p| !is_refusal(p)) {
                Some(p) => (state_of_problem(p), Some(p.to_owned())),
                None if !looked || problem.is_some() => (S::NotChecked, None),
                // Found. Automatically: something stopped it half-way.
                None => (S::Waiting, refused.map(|r| r.as_str().to_owned())),
            };
        }
    };
    (state, refused.map(|r| r.as_str().to_owned()))
}

/// A refusal that was remembered so that it is recorded once ([`record_refused`]).
/// It says nothing once it does not hold any more.
fn is_refusal(problem: &str) -> bool {
    RECORDED.iter().any(|r| r.as_str() == problem)
}

/// The refusals worth an entry in the Changes list: somebody's address is not
/// what it should be.
const RECORDED: [Refused; 3] = [
    Refused::AddressDiffers,
    Refused::BelongsToOther,
    Refused::ConnectedElsewhere,
];

/// The state of a remembered problem.
fn state_of_problem(problem: &str) -> SsoMailState {
    match problem {
        "not_found" => SsoMailState::NoMailbox,
        "sign_in_blocked" | "imap_off" => SsoMailState::Blocked,
        // Only an administrator can change these.
        "changes_off" | "read_only_key" | "not_set_up" | "another_mail_server" => {
            SsoMailState::Waiting
        }
        p if p.starts_with("key_") => SsoMailState::Waiting,
        _ => SsoMailState::Unavailable,
    }
}

/// The Mail column for one person of a provider.
pub(super) fn person_mail(
    c: &wemailit_sql::Conn,
    shared: &smail::Shared,
    user_id: i64,
    provider_id: &str,
    now: i64,
) -> anyhow::Result<Option<SsoPersonMail>> {
    let Some(f) = smail::facts_with(c, shared, user_id, provider_id)? else {
        return Ok(None);
    };
    let link = link_now(c, &f, now)?;
    let (state, reason) = state_of(&f, link);
    if state == SsoMailState::None {
        return Ok(None);
    }
    let connected = matches!(state, SsoMailState::Connected | SsoMailState::Stopped);
    let record = f.connected.as_ref();
    let (at, by, by_name) = match (record, state) {
        (Some(r), _) if connected => (
            Some(r.connected_at),
            Some(r.connected_by.clone()),
            r.connected_by_name.clone(),
        ),
        (Some(r), SsoMailState::Disconnected) => (
            r.disconnected.map(|(at, _)| at),
            r.disconnected.map(|(_, by)| by.as_str().to_owned()),
            r.disconnected_by_name.clone(),
        ),
        _ => (None, None, None),
    };
    Ok(Some(SsoPersonMail {
        state,
        reason,
        mailbox: match record {
            Some(r) if connected => r.mailbox.clone(),
            _ => f.user.email.clone(),
        },
        at,
        by,
        by_name,
        other: f.other.as_ref().map(|o| SsoMailOther {
            id: o.public_id.clone(),
            name: o.name.clone(),
        }),
        address_verified: f.sign_in.as_ref().is_some_and(|s| s.email_verified),
        can_connect: !matches!(
            state,
            SsoMailState::Connected
                | SsoMailState::Connecting
                | SsoMailState::NoMailbox
                | SsoMailState::Blocked
        ) && f.allowed(ConnectedBy::Administrator).is_ok(),
    }))
}

/// The person's provider: the one their mailbox is connected for, else the one
/// this session signed in with, or the last one.
fn provider_of(c: &wemailit_sql::Conn, current: &CurrentSession) -> anyhow::Result<Option<String>> {
    if let Some(id) = smail::live_provider(c, current.session.user.id)? {
        return Ok(Some(id));
    }
    if let Some(id) = current
        .session
        .method
        .strip_prefix(&store::session_method_sso(""))
    {
        return Ok(Some(id.to_owned()));
    }
    smail::last_provider(c, current.session.user.id)
}

/// The person's view, with the facts it was made from.
fn own_view(
    c: &wemailit_sql::Conn,
    current: &CurrentSession,
    now: i64,
) -> anyhow::Result<(SsoMailView, Option<(Facts, LinkNow)>)> {
    let user = &current.session.user;
    let facts = match provider_of(c, current)? {
        Some(p) => smail::facts(c, user.id, &p)?,
        None => None,
    };
    let known = match facts {
        Some(f) => {
            let link = link_now(c, &f, now)?;
            // While Single Sign-On is off only what is connected is said.
            (f.enabled || link != LinkNow::Nothing).then_some((f, link))
        }
        None => None,
    };
    let Some((f, link)) = known else {
        return Ok((
            SsoMailView {
                state: SsoMailState::None,
                address: user.email.clone(),
                provider_name: None,
                connected_at: None,
                disconnected_at: None,
                disconnected_by_you: false,
                can_connect: false,
            },
            None,
        ));
    };
    let (state, _) = state_of(&f, link);
    let connected = matches!(state, SsoMailState::Connected | SsoMailState::Stopped);
    let record = f.connected.as_ref();
    let ended = record
        .filter(|_| state == SsoMailState::Disconnected)
        .and_then(|r| r.disconnected);
    let view = SsoMailView {
        state,
        address: match record {
            Some(r) if connected => r.mailbox.clone(),
            _ => f.user.email.clone(),
        },
        provider_name: Some(f.provider.button_name.clone()),
        connected_at: record.filter(|_| connected).map(|r| r.connected_at),
        disconnected_at: ended.map(|(at, _)| at),
        disconnected_by_you: ended.is_some_and(|(_, by)| by == DisconnectedBy::Person),
        can_connect: matches!(state, SsoMailState::Stopped | SsoMailState::Disconnected)
            && f.allowed(ConnectedBy::Person).is_ok(),
    };
    Ok((view, Some((f, link))))
}

async fn read_own(
    state: &AppState,
    current: &CurrentSession,
) -> ApiResult<(SsoMailView, Option<(Facts, LinkNow)>)> {
    let (cur, now) = (current.clone(), state.clock().now());
    Ok(state.db().call(move |c| own_view(c, &cur, now)).await?)
}

/// The mailbox belongs to a person: not the recovery sign-in.
fn refuse_recovery(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "The recovery sign-in cannot open mail. Sign in normally to read your mail.",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Connecting
// ---------------------------------------------------------------------------

/// Why a person may have the mailbox with their address, for [`Kind`].
#[derive(Clone)]
pub(super) struct Grant {
    /// The provider whose account it is connected for.
    provider_id: String,
    provider_slug: String,
    verified: bool,
    by: ConnectedBy,
    /// The administrator's session, for [`ConnectedBy::Administrator`]: it must
    /// still be there at the end.
    administrator: Option<Box<CurrentSession>>,
}

impl Grant {
    fn new(f: &Facts, by: ConnectedBy, administrator: Option<Box<CurrentSession>>) -> Self {
        Self {
            provider_id: f.provider.public_id.clone(),
            provider_slug: f.provider.slug.clone(),
            verified: f.sign_in.as_ref().is_some_and(|s| s.email_verified),
            by,
            administrator,
        }
    }

    /// The audit details, without the result.
    pub(super) fn details(&self, user: &User, mailbox: &str) -> Value {
        json!({
            "target": mailbox,
            "person": user.name,
            "personId": user.public_id,
            "provider": self.provider_slug,
            "by": self.by.as_str(),
            "addressVerified": self.verified,
        })
    }

    /// Whether it is still allowed, inside the transaction that records the
    /// link, and the connection itself. Returns the refusal.
    pub(super) fn record(
        &self,
        tx: &wemailit_sql::Conn,
        user_id: i64,
        mailbox: &str,
        now: i64,
    ) -> anyhow::Result<Option<Failure>> {
        if let Some(admin) = &self.administrator {
            if store::live_session_passive(tx, &admin.token_hash, now)?.is_none() {
                return Ok(Some(Failure::refused(
                    "signed_out",
                    AppError::unauthenticated(),
                )));
            }
            if !super::people::actor_still_administrator(tx, admin)? {
                return Ok(Some(Failure::refused(
                    "not_administrator",
                    super::people::no_longer_administrator(),
                )));
            }
        }
        let Some(f) = smail::facts(tx, user_id, &self.provider_id)? else {
            return Ok(Some(not_allowed(Refused::SignInAgain)));
        };
        if !f.user.email.eq_ignore_ascii_case(mailbox) {
            return Ok(Some(not_allowed(Refused::AddressDiffers)));
        }
        if let Err(why) = f.allowed(self.by) {
            return Ok(Some(not_allowed(why)));
        }
        let name = self
            .administrator
            .as_ref()
            .map(|a| a.session.user.name.as_str());
        smail::connect(tx, &f, self.by, name, now)?;
        Ok(None)
    }
}

/// The refusal for an administrator who connects a mailbox (a person never sees
/// why).
pub(super) fn not_allowed(why: Refused) -> Failure {
    let message = match why {
        Refused::SingleSignOnOff => "Single Sign-On is off. Turn it on first.",
        Refused::NotSignedIn => "This person is blocked, or has not finished signing in yet.",
        Refused::SignInAgain => {
            "This person has not signed in with this provider since mailboxes can be connected. \
             Ask them to sign in once."
        }
        Refused::AddressDiffers => {
            "The provider sent another email address than the person has in WeMailIt, so their \
             mailbox is not certain."
        }
        Refused::BelongsToOther => "This address or mailbox belongs to another person in WeMailIt.",
        Refused::LinkedWithPassword => "This person linked the mailbox with its password already.",
        Refused::ConnectedElsewhere
        | Refused::DisconnectedByPerson
        | Refused::DisconnectedByAdministrator
        | Refused::AskAnAdministrator
        | Refused::Off => "This mailbox has to be connected by an administrator.",
    };
    Failure::refused(why.as_str(), conflict(message))
}

/// Remembers how a look or a try ended.
async fn remember(
    state: &AppState,
    user_id: i64,
    provider_id: &str,
    problem: Option<String>,
) -> anyhow::Result<()> {
    let (p, now) = (provider_id.to_owned(), state.clock().now());
    state
        .db()
        .call(move |c| smail::set_problem(c, user_id, &p, problem.as_deref(), now))
        .await
}

/// Remembers why a try failed, and that an app password was made for nothing.
async fn remember_failure(
    state: &AppState,
    user_id: i64,
    provider_id: &str,
    failure: &Failure,
) -> anyhow::Result<()> {
    let (p, now) = (provider_id.to_owned(), state.clock().now());
    let (reason, made) = (failure.reason.clone(), failure.made);
    state
        .db()
        .call(move |c| {
            smail::set_problem(c, user_id, &p, Some(&reason), now)?;
            if made {
                smail::made_for_nothing(c, user_id, &p, now)?;
            }
            Ok(())
        })
        .await
}

/// Lists a refusal under Changes: somebody's address is not what it should be.
/// `who`: the administrator who tried; `None`, WeMailIt, and then only once until
/// something changes.
async fn record_refused(
    state: &AppState,
    f: &Facts,
    who: Option<Actor>,
    by: ConnectedBy,
    why: Refused,
) -> anyhow::Result<()> {
    let before = f.sign_in.as_ref().and_then(|s| s.problem.as_deref());
    if !RECORDED.contains(&why) || (who.is_none() && before == Some(why.as_str())) {
        return Ok(());
    }
    let grant = Grant::new(f, by, None);
    let mut d = grant.details(&f.user, &f.user.email);
    d["result"] = "refused".into();
    d["reason"] = why.as_str().into();
    let (user_id, provider) = (f.user.id, f.provider.public_id.clone());
    let now = state.clock().now();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            smail::set_problem(&tx, user_id, &provider, Some(why.as_str()), now)?;
            link_to_me::audit_by(&tx, who.as_ref(), CONNECTED, d, now)?;
            Ok(tx.commit()?)
        })
        .await
}

/// Ask An Administrator: only looks whether the mailbox is there.
async fn look(state: &AppState, mailbox: &str) -> Option<String> {
    let loaded = match mailcow::load(state, false).await {
        Ok(l) => l,
        Err(e) => return Some(e.audit().1),
    };
    match current_mailbox(state, &loaded, mailbox).await {
        Ok(m) if m.state != MailboxState::Allowed => Some("sign_in_blocked".into()),
        Ok(m) if m.protocols.imap == Some(false) => Some("imap_off".into()),
        Ok(_) => None,
        Err(e) => Some(e.audit().1),
    }
}

/// Connects the mailbox with the address of `f.user`, which `by` may do: as a
/// task that ends whatever happens to the request. `Ok(false)`: still running.
async fn connect(
    state: &AppState,
    f: &Facts,
    loaded: mailcow::Loaded,
    asked: (Option<Actor>, IpAddr),
    by: ConnectedBy,
    administrator: Option<Box<CurrentSession>>,
    answer_by: tokio::time::Instant,
) -> Result<bool, Failure> {
    let user = f.user.clone();
    let owner = mail::owner_of(&user.public_id)?;
    let guard = OwnerGuard::take(state, owner.as_str())?;
    let provider = f.provider.public_id.clone();
    let grant = Grant::new(f, by, administrator);
    let (user_id, mailbox) = (user.id, user.email.clone());
    let details = grant.details(&user, &mailbox);
    let who = asked.0.clone();
    let job = Job::new(
        state,
        loaded,
        asked,
        (user, owner, guard),
        mailbox,
        Kind::SingleSignOn(grant),
    )
    .await;
    let job = match job {
        Ok(job) => job,
        Err(failure) => {
            // Recorded, but not again for every look that ends the same way.
            let before = f.sign_in.as_ref().and_then(|s| s.problem.as_deref());
            if by != ConnectedBy::Automatic || before != Some(&*failure.reason) {
                let mut d = details;
                d["result"] = failure.result.into();
                d["reason"] = (*failure.reason).into();
                let now = state.clock().now();
                state
                    .db()
                    .call(move |c| link_to_me::audit_by(c, who.as_ref(), CONNECTED, d, now))
                    .await?;
            }
            remember_failure(state, user_id, &provider, &failure).await?;
            return Err(failure);
        }
    };
    let st = state.clone();
    let task = state.mailcow_change_tasks().spawn(async move {
        let done = job.run().await;
        if let Err(failure) = &done {
            if let Err(e) = remember_failure(&st, user_id, &provider, failure).await {
                tracing::error!(error = %e, "why a mailbox was not connected could not be kept");
            }
        }
        done
    });
    match tokio::time::timeout_at(answer_by, task).await {
        Ok(Ok(done)) => done.map(|()| true),
        Ok(Err(e)) => Err(Failure::from(anyhow::anyhow!(
            "the task connecting a mailbox failed: {e}"
        ))),
        Err(_) => Ok(false),
    }
}

/// `check` and `connect` of the person: looks or connects when it is due, and
/// answers how it stands afterwards. Never why not: that is for administrators.
async fn try_own(
    state: &AppState,
    current: &CurrentSession,
    ip: IpAddr,
    by: ConnectedBy,
) -> ApiResult<SsoMailView> {
    let answer_by = tokio::time::Instant::now() + ANSWER_WAIT;
    let (view, found) = read_own(state, current).await?;
    let Some((f, link)) = found else {
        return Ok(view);
    };
    let pressed = by == ConnectedBy::Person;
    // Connected or being connected: nothing to do. One that stopped working is
    // connected again only by a press.
    if matches!(link, LinkNow::Connecting | LinkNow::Working)
        || (link == LinkNow::Stopped && !pressed)
        || (pressed && !view.can_connect)
    {
        return Ok(view);
    }
    let allowed = f.allowed(by);
    match allowed {
        Ok(()) | Err(Refused::AskAnAdministrator) => {}
        Err(why) => {
            // Only what WeMailIt would have done by itself was refused.
            if !pressed && f.provider.mail_access == MailAccess::Automatic {
                record_refused(state, &f, None, by, why).await?;
            }
            return Ok(view);
        }
    }
    if let (false, Some(s)) = (pressed, &f.sign_in) {
        let now = state.clock().now();
        // A remembered refusal is no answer of Mailcow.
        let looked = !s.problem.as_deref().is_some_and(is_refusal)
            && s.checked_at.is_some_and(|at| now < at + LOOK_AGAIN_SECONDS);
        if looked || (allowed.is_ok() && s.next_try_at.is_some_and(|at| now < at)) {
            return Ok(view);
        }
    }
    // Counted only when Mailcow is asked: the Mail page looks once a minute.
    throttle_hit(state, Scope::MailboxLinkRequests, &f.user)?;
    let (user_id, provider) = (f.user.id, f.provider.public_id.clone());
    if allowed.is_err() {
        let problem = look(state, &f.user.email).await;
        remember(state, user_id, &provider, problem).await?;
    } else {
        let loaded = match link_to_me::changeable(state).await {
            Ok(l) => l,
            Err(e) => {
                remember(state, user_id, &provider, Some(e.audit().1)).await?;
                return Ok(read_own(state, current).await?.0);
            }
        };
        // The person asked only when they pressed Connect.
        let who = pressed.then(|| actor(current, ip));
        match connect(state, &f, loaded, (who, ip), by, None, answer_by).await {
            // Another request connects it, or changes their mailboxes.
            Err(e) if matches!(&e.error, AppError::Internal(_)) => return Err(e.error),
            Ok(_) | Err(_) => {}
        }
    }
    Ok(read_own(state, current).await?.0)
}

/// How your mailbox stands, for a person who signs in with single sign-on.
#[utoipa::path(
    get,
    path = "/account/single-sign-on-mailbox",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "How it stands (`none` without single sign-on)", body = SsoMailView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: the recovery sign-in", body = ApiError),
    )
)]
pub async fn get_own(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<SsoMailView>> {
    refuse_recovery(&current)?;
    Ok(Json(read_own(&state, &current).await?.0))
}

/// Looks for your mailbox in Mailcow, and connects it when the provider is set
/// to do so automatically (the Mail page, while there is no mail; Check Again).
/// Never connects one that was disconnected, or that stopped working. Answers
/// how it stands afterwards; `connecting` when that takes longer.
#[utoipa::path(
    post,
    path = "/account/single-sign-on-mailbox/check",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "How it stands now", body = SsoMailView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: the recovery sign-in; `csrf_rejected`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn check_own(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Json<SsoMailView>> {
    refuse_recovery(&current)?;
    Ok(Json(
        try_own(&state, &current, ip, ConnectedBy::Automatic).await?,
    ))
}

/// Connect Mailbox and Connect Again: connects a mailbox that was connected to
/// you before and that you disconnected, or whose app password stopped working.
/// Not one an administrator disconnected.
#[utoipa::path(
    post,
    path = "/account/single-sign-on-mailbox/connect",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "How it stands now", body = SsoMailView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: the recovery sign-in; `csrf_rejected`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn connect_own(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Json<SsoMailView>> {
    refuse_recovery(&current)?;
    Ok(Json(
        try_own(&state, &current, ip, ConnectedBy::Person).await?,
    ))
}

// ---------------------------------------------------------------------------
// Disconnecting
// ---------------------------------------------------------------------------

/// Ends the connection of `target`: here in one transaction, then in Mailcow if
/// it can. `administrator`: their session, checked again in the transaction.
async fn disconnect(
    state: &AppState,
    who: Actor,
    target: User,
    administrator: Option<CurrentSession>,
) -> ApiResult<()> {
    let answer_by = tokio::time::Instant::now() + ANSWER_WAIT;
    let owner = mail::owner_of(&target.public_id)?;
    let _guard = OwnerGuard::take(state, owner.as_str())?;
    let now = state.clock().now();
    let (by, user_id, person) = (who.clone(), target.id, target.name.clone());
    let (accounts, mailbox, rows) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if let Some(a) = &administrator {
                if !super::people::actor_still_administrator(&tx, a)? {
                    return Ok(Err(super::people::no_longer_administrator()));
                }
            }
            let accounts = slinks::accounts_linked_by(&tx, user_id, LinkedBy::SingleSignOn)?;
            let before = smail::connected(&tx, user_id)?;
            let (kind, why) = match &administrator {
                Some(_) => (DisconnectedBy::Administrator, "administrator"),
                None => (DisconnectedBy::Person, "person"),
            };
            let name = administrator.as_ref().map(|a| a.session.user.name.as_str());
            let ended = smail::disconnect(&tx, user_id, kind, name, now)?;
            let Some(before) = before.filter(|_| ended) else {
                return Ok(Err(AppError::new(
                    StatusCode::NOT_FOUND,
                    ErrorCode::NotFound,
                    "No mailbox is connected through single sign-on.",
                )));
            };
            let links = link_to_me::end_links_in_tx(&tx, Some(&by), user_id, Some(why), now)?;
            if links == 0 {
                // Nothing was open any more; that they cannot connect it again is new.
                let d = json!({
                    "target": before.mailbox,
                    "result": "done",
                    "person": person,
                    "why": why,
                });
                link_to_me::audit_by(&tx, Some(&by), link_to_me::DISCONNECTED, d, now)?;
            }
            let rows = slinks::open_app_passwords(&tx, user_id, &before.mailbox)?;
            tx.commit()?;
            Ok(Ok((accounts, before.mailbox, rows)))
        })
        .await??;
    state.stop_background_sync_of(&target.public_id);
    let handle = state.engine().for_owner(owner);
    for id in accounts {
        forget_password(&handle, wemailit_core::AccountId(id)).await;
    }
    let task = state
        .mailcow_change_tasks()
        .spawn(link_to_me::turn_off_unlinked(
            state.clone(),
            who,
            mailbox,
            rows,
        ));
    // Whatever Mailcow says is recorded, and tried again by the background.
    match tokio::time::timeout_at(answer_by, task).await {
        Ok(Ok(off)) => {
            off?;
        }
        Ok(Err(e)) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "the task disconnecting a mailbox failed: {e}"
            )))
        }
        Err(_) => {}
    }
    Ok(())
}

/// Disconnects your mailbox that was connected through single sign-on: it leaves
/// your Mail at once, WeMailIt erases its app password and turns it off in
/// Mailcow (later, if Mailcow does not let it now). No mail is deleted. It is
/// not connected again by itself.
#[utoipa::path(
    post,
    path = "/account/single-sign-on-mailbox/disconnect",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Disconnected; how it stands now", body = SsoMailView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: the recovery sign-in; `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: none is connected", body = ApiError),
        (status = 409, description = "`conflict`: another change of your mailboxes runs", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn disconnect_own(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Json<SsoMailView>> {
    refuse_recovery(&current)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    disconnect(&state, actor(&current, ip), user, None).await?;
    Ok(Json(read_own(&state, &current).await?.0))
}

// ---------------------------------------------------------------------------
// Administrators
// ---------------------------------------------------------------------------

/// The person and provider an administrator acts on.
async fn target_of(
    state: &AppState,
    current: &CurrentSession,
    provider_id: String,
    user_id: String,
) -> ApiResult<Facts> {
    let actor_id = current.session.user.id;
    let not_found = || {
        AppError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "This person or provider does not exist (any more).",
        )
    };
    state
        .db()
        .call(move |c| {
            let Some(target) = store::user_by_public_id(c, &user_id)? else {
                return Ok(Err(not_found()));
            };
            if store::out_of_group_reach(c, actor_id, &target)? {
                return Ok(Err(super::admin::group_administrator_refused()));
            }
            Ok(smail::facts(c, target.id, &provider_id)?.ok_or_else(not_found))
        })
        .await?
}

/// Connect Mailbox: connects the mailbox with the person's address to them. For
/// a provider set to Ask An Administrator, and for one that was disconnected or
/// connected for another provider account before. Needs a fresh "Confirm It Is
/// You".
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/connect",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("userId" = String, Path, description = "Person id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Connected, or still running (`connecting`); the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such person, provider or mailbox", body = ApiError),
        (status = 409, description = "`conflict` (the address is another person's or not the one the provider sent, connected already, sign-in blocked, IMAP off, or another change runs), `mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`, or `mail_authentication_failed`: the mail server did not accept the new app password, which was turned off again", body = ApiError),
        (status = 429, description = "`rate_limited` or `mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`, `mailcow_outcome_unknown` or `mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn connect_person(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let answer_by = tokio::time::Instant::now() + ANSWER_WAIT;
    let loaded = require_change(&state, &current, ip).await?;
    super::account::require_proof(&current, state.clock().now())?;
    throttle_hit(&state, Scope::MailboxLinkRequests, &current.session.user)?;
    let f = target_of(&state, &current, provider_id, user_id).await?;
    let by = ConnectedBy::Administrator;
    if let Err(why) = f.allowed(by) {
        record_refused(&state, &f, Some(actor(&current, ip)), by, why).await?;
        return Err(not_allowed(why).error);
    }
    connect(
        &state,
        &f,
        loaded,
        (Some(actor(&current, ip)), ip),
        by,
        Some(Box::new(current.clone())),
        answer_by,
    )
    .await
    .map_err(|e| e.error)?;
    super::sso_admin::read_page(&state, &current).await
}

/// Disconnect Mailbox: the person keeps their sign-in, but has no mail. Only an
/// administrator connects it again; for one the person disconnected, that is all
/// that changes. Also while Single Sign-On is off. No mail is deleted.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/disconnect",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("userId" = String, Path, description = "Person id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Disconnected; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such person or provider, or none is connected", body = ApiError),
        (status = 409, description = "`conflict`: another change of the person's mailboxes runs", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn disconnect_person(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    super::admin::refuse_from_recovery(&current, "single sign-on mailboxes")?;
    super::account::require_proof(&current, state.clock().now())?;
    throttle_hit(&state, Scope::MailboxLinkRequests, &current.session.user)?;
    let f = target_of(&state, &current, provider_id, user_id).await?;
    disconnect(&state, actor(&current, ip), f.user, Some(current.clone())).await?;
    super::sso_admin::read_page(&state, &current).await
}
