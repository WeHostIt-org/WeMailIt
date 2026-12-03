//! The person's own links (people-and-devices.html, views 1 and 2): Link
//! Mailbox (Settings → Mail Accounts) and the single sign-on self-link
//! (Settings → Sign-In Methods).
//!
//! # Link Mailbox (decisions 3 and 4)
//!
//! `POST /account/mailbox` links the person's mailbox at the administrator's
//! Mail Server (never a server named by the request or derived from the
//! address). In this order:
//!
//! 1. Only from a session signed in with the **WeMailIt password**
//!    (`local_accounts`, standard): a Mailbox Login, single sign-on or recovery
//!    session is refused (`403`). This is what makes linking safe for an
//!    administrator (decision 3): Mailbox Login stays refused for
//!    administrators, so whoever controls the mail server still cannot become
//!    one.
//! 2. At most 20 requests in 15 minutes per person (`429`).
//! 3. A Mail Server must be configured (`409`); the address must be valid and
//!    in Mailbox Login's allowed domains when the administrator listed some
//!    (`422`, naming the domains); an administrator links only the mailbox with
//!    their own WeMailIt address (`422`). One mailbox for now: a person who
//!    already has a shown mailbox at the Mail Server gets `409`.
//! 4. The password is checked by an IMAP login at the Mail Server, under the
//!    same per-client cap, check pool and time limit as Mailbox Login, and a
//!    per-person back-off (5 wrong passwords, then waits from 30 seconds up to
//!    15 minutes; a wrong password is counted before the server is asked and
//!    given back only when it was never checked). Wrong password: `422
//!    mail_authentication_failed`; not reachable: `502`. Nothing is stored
//!    before the mail server accepted the password.
//! 5. Only then: if the address is **another person's** WeMailIt address the
//!    link is refused (`409`). Asked only after the password was accepted, so
//!    this tells nothing to someone who does not control the mailbox.
//! 6. The mail engine adds the account (it logs in once more) and stores the
//!    password encrypted, or — for an account of the same address the person
//!    unlinked before — stores the new password and shows the account again
//!    with the mail it kept. Recorded as `mail.mailbox_linked`.
//!
//! `PUT /account/mailbox/{accountId}/password` (Replace Password) follows the
//! same rules for a shown mailbox; recorded as `mail.password_replaced`.
//!
//! `POST /account/mailbox/{accountId}/unlink` (any standard session of the
//! person) removes the stored passwords and marks the account unlinked: it is
//! hidden from every session, every mail route and the background sync, and
//! its downloaded mail is kept (nothing is deleted on the mail server or in
//! WeMailIt). Linking the same address again shows it again. Recorded as
//! `mail.mailbox_unlinked`.
//!
//! # Single sign-on self-link (decisions 20 to 23)
//!
//! `POST /account/sso/{providerId}/link` starts a provider sign-in that links
//! instead of signing in: only from a WeMailIt-password session, after Confirm
//! It Is You, with single sign-on on and the provider usable, the person not
//! linked to it yet, and — for an administrator — only while the administrator
//! setting allows single sign-on for administrators. At most 10 starts and
//! unlinks in 15 minutes per person. The browser comes back to the callback
//! (see `api::oidc`), which links only for the same person in the same browser
//! session and only when the provider's verified `email` claim is the person's
//! WeMailIt address; any other outcome changes nothing and sends the browser to
//! Settings → Sign-In Methods with a reason class (never an address).
//!
//! `POST /account/sso/{providerId}/unlink` removes the person's link, ending
//! the sessions signed in with it; refused while it is the person's only way
//! in (no WeMailIt password they can use and no other link). Recorded as
//! `sso.self_unlinked`.
#![allow(clippy::missing_errors_doc)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::{Secret, SecretKind};

use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use super::mailbox_login::{check_mailbox_password_at, checks_busy, MailboxCheck};
use crate::mail;
use crate::settings::{normalize_email, Errors, MailServer, SecretString};
use crate::store::{self, NewAudit, Role, SessionKind, User};
use crate::throttle::Scope;
use crate::AppState;

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The Mail Server, as Link Mailbox shows it (read-only).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkMailServerView {
    /// The IMAP host.
    pub host: String,
    /// The IMAP port.
    pub port: u16,
}

/// One of the person's shown mailboxes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkedMailboxView {
    /// The mail account id (as in `/mail/accounts`).
    pub account_id: String,
    /// The mailbox address.
    pub email: String,
    /// It is the mailbox with the person's WeMailIt address.
    pub main: bool,
    /// Its password is stored (encrypted).
    pub password_saved: bool,
    /// When it was linked here, if known.
    pub linked_at: Option<i64>,
}

/// Settings → Mail Accounts.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxLinkResponse {
    /// The person's WeMailIt address (the form's default).
    pub address: String,
    /// The person is an administrator (only their own address can be linked).
    pub administrator: bool,
    /// The Mail Server, or `null` when the administrator has not set one up.
    pub mail_server: Option<LinkMailServerView>,
    /// Only addresses at these domains can be linked; empty: any.
    pub allowed_domains: Vec<String>,
    /// This session can link (it was signed in with the WeMailIt password).
    pub can_link: bool,
    /// The shown mailboxes at the Mail Server (at most one for now).
    pub mailboxes: Vec<LinkedMailboxView>,
}

/// `POST /account/mailbox`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkMailboxRequest {
    /// The mailbox address.
    pub email: String,
    /// The mailbox password (checked with the mail server, stored encrypted
    /// only if accepted; never shown again).
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

/// `PUT /account/mailbox/{accountId}/password`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceMailboxPasswordRequest {
    /// The new mailbox password.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

/// The mailbox after linking.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkMailboxResponse {
    /// The mailbox.
    pub mailbox: LinkedMailboxView,
    /// It was unlinked before and is shown again with the mail it kept.
    pub shown_again: bool,
}

/// One single sign-on provider on Settings → Sign-In Methods.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnSsoProviderView {
    /// Provider id.
    pub id: String,
    /// Its name ("Sign In With {name}").
    pub name: String,
    /// The person's account is linked to it.
    pub linked: bool,
    /// When the link was made.
    pub linked_at: Option<i64>,
    /// When it was last used to sign in.
    pub last_used_at: Option<i64>,
}

/// Settings → Sign-In Methods.
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInMethodsResponse {
    /// The person's WeMailIt address: a provider's verified address must be it.
    pub address: String,
    /// The person is an administrator.
    pub administrator: bool,
    /// The person has a WeMailIt password.
    pub has_password: bool,
    /// Signing in with a WeMailIt password is on.
    pub password_sign_in_on: bool,
    /// Mailbox Login is on.
    pub mailbox_login_on: bool,
    /// The person's shown mailbox at the Mail Server, if any.
    pub linked_mailbox: Option<String>,
    /// Single sign-on is on.
    pub sso_on: bool,
    /// Administrators may use single sign-on.
    pub administrators_may_use_sso: bool,
    /// This session can link (signed in with the WeMailIt password).
    pub can_link: bool,
    /// The providers the person can use or is linked to.
    pub providers: Vec<OwnSsoProviderView>,
}

/// `POST /account/sso/{providerId}/link`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoLinkStartResponse {
    /// Where the browser goes next (the provider's sign-in page).
    pub url: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn forbidden(message: &str) -> AppError {
    AppError::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
}

fn conflict(message: &str) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

fn not_found() -> AppError {
    AppError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "Not found.")
}

fn field_error(field: &str, code: &str, message: &str) -> AppError {
    let mut e = Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

fn wrong_password() -> AppError {
    AppError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::MailAuthenticationFailed,
        "The mail server did not accept this password. Check it and try again. Nothing was saved.",
    )
}

fn unreachable() -> AppError {
    AppError::new(
        StatusCode::BAD_GATEWAY,
        ErrorCode::MailServerUnavailable,
        "The mail server could not be reached. Nothing was saved. Try again in a few minutes.",
    )
}

/// The session was signed in with the WeMailIt password (standard).
fn password_session(current: &CurrentSession) -> bool {
    current.session.kind == SessionKind::Standard
        && current.session.method == store::SESSION_METHOD_LOCAL
}

fn require_password_session(current: &CurrentSession, what: &str) -> ApiResult<()> {
    if password_session(current) {
        Ok(())
    } else {
        Err(forbidden(&format!(
            "{what} while signed in with your WeMailIt password. Sign out and sign in with it, then try again."
        )))
    }
}

fn require_standard_session(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Standard {
        Ok(())
    } else {
        Err(forbidden("This sign-in cannot change your own links."))
    }
}

fn throttle_hit(state: &AppState, scope: Scope, user: &User) -> ApiResult<()> {
    let limit = match scope {
        Scope::SsoSelfLink => state.throttle().policies.sso_self_link,
        _ => state.throttle().policies.mailbox_link_requests,
    };
    state
        .throttle()
        .hit(scope, &user.public_id, limit, state.clock().now())
        .map_err(|r| AppError::rate_limited(r.0))
}

fn audit_self(
    conn: &wemailit_sql::Conn,
    user: &User,
    ip: &str,
    action: &str,
    details: serde_json::Value,
    now: i64,
) -> anyhow::Result<()> {
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action,
            client_ip: Some(ip),
            details,
        },
        now,
    )
}

/// The person's place among the people whose mailbox is being linked or
/// changed right now (`AppState::linking_mailbox`): a second request of the
/// same person waits for nothing and gets `409` instead of racing the first
/// (two accounts for one mailbox). Freed when dropped.
struct OwnerGuard {
    busy: Arc<Mutex<HashSet<String>>>,
    owner: String,
}

impl OwnerGuard {
    fn take(state: &AppState, owner: &str) -> ApiResult<Self> {
        let busy = Arc::clone(state.linking_mailbox());
        let inserted = busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(owner.to_owned());
        if inserted {
            Ok(Self {
                busy,
                owner: owner.to_owned(),
            })
        } else {
            Err(conflict(
                "Your mailbox is being changed in another window. Wait a moment and try again.",
            ))
        }
    }
}

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.owner);
    }
}

/// What Link Mailbox needs from the database.
struct Facts {
    server: Option<MailServer>,
    allowed_domains: Vec<String>,
    hidden: Vec<i64>,
    passwords: Vec<i64>,
}

async fn facts(state: &AppState, owner: &str) -> ApiResult<Facts> {
    let owner = owner.to_owned();
    Ok(state
        .db()
        .call(move |c| {
            let sign_in = store::sign_in(c)?;
            Ok(Facts {
                server: store::mail_server(c)?,
                allowed_domains: sign_in.map_or_default(|s| s.mailbox.allowed_domains),
                hidden: store::links::hidden_accounts(c, &owner)?,
                passwords: store::mail_secret_versions(c, &owner)?
                    .into_iter()
                    .map(|(account, _)| account)
                    .collect(),
            })
        })
        .await?)
}

fn domain_allowed(email: &str, allowed: &[String]) -> bool {
    let domain = email.rsplit_once('@').map_or("", |(_, d)| d);
    allowed.is_empty() || allowed.iter().any(|d| d.eq_ignore_ascii_case(domain))
}

fn same_address(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn view(
    user: &User,
    id: i64,
    email: &str,
    passwords: &[i64],
    linked_at: Option<i64>,
) -> LinkedMailboxView {
    LinkedMailboxView {
        account_id: id.to_string(),
        email: email.to_owned(),
        main: same_address(email, &user.email),
        password_saved: passwords.contains(&id),
        linked_at,
    }
}

/// The person's shown accounts at the Mail Server.
async fn shown_mailboxes(
    state: &AppState,
    user: &User,
    owner: &wemailit_core::OwnerId,
    imap: &wemailit_core::ServerEndpoint,
    facts: &Facts,
) -> ApiResult<Vec<LinkedMailboxView>> {
    let accounts = state
        .engine()
        .for_owner(owner.clone())
        .restricted_to_imap(&imap.fingerprint())
        .accounts()
        .await
        .map_err(|e| super::mail::mail_error(&e))?;
    let mut out = Vec::new();
    for a in accounts
        .into_iter()
        .filter(|a| !facts.hidden.contains(&a.id.0))
    {
        let o = owner.as_str().to_owned();
        let id = a.id.0;
        let link = state
            .db()
            .call(move |c| store::links::account_link(c, &o, id))
            .await?;
        out.push(view(
            user,
            id,
            &a.config.email,
            &facts.passwords,
            link.and_then(|l| l.linked_at),
        ));
    }
    Ok(out)
}

/// Checks a mailbox password at the Mail Server under the person's back-off.
async fn check_password(
    state: &AppState,
    ip: std::net::IpAddr,
    user: &User,
    imap: &wemailit_core::ServerEndpoint,
    email: &str,
    password: &SecretString,
) -> ApiResult<()> {
    let policy = state.throttle().policies.mailbox_link;
    let now = state.clock().now();
    let key = user.public_id.as_str();
    let reserved = state
        .throttle()
        .reserve_failure(Scope::MailboxLink, key, policy, now)
        .map_err(|r| AppError::rate_limited(r.0))?;
    match check_mailbox_password_at(state, ip, imap, email, password).await {
        MailboxCheck::Accepted => {
            state.throttle().success(Scope::MailboxLink, key, now);
            Ok(())
        }
        MailboxCheck::Rejected => Err(wrong_password()),
        MailboxCheck::Busy => {
            state
                .throttle()
                .release_failure(Scope::MailboxLink, key, reserved, policy, now);
            Err(checks_busy())
        }
        MailboxCheck::Unavailable => {
            state
                .throttle()
                .release_failure(Scope::MailboxLink, key, reserved, policy, now);
            Err(unreachable())
        }
    }
}

/// An engine error while storing a mailbox whose password was just accepted.
fn store_error(e: &wemailit_core::MailError) -> AppError {
    match e.code {
        wemailit_core::ErrorCode::AuthenticationFailed => wrong_password(),
        wemailit_core::ErrorCode::ConnectionFailed
        | wemailit_core::ErrorCode::Timeout
        | wemailit_core::ErrorCode::ServerRejected => unreachable(),
        _ => super::mail::mail_error(e),
    }
}

// ---------------------------------------------------------------------------
// Link Mailbox
// ---------------------------------------------------------------------------

/// Settings → Mail Accounts: the person's mailbox and what Link Mailbox needs.
#[utoipa::path(
    get,
    path = "/account/mailbox",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "The person's mailbox and the Mail Server", body = MailboxLinkResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn get_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<MailboxLinkResponse>> {
    let user = current.session.user.clone();
    let owner = mail::owner_of(&user.public_id)?;
    let facts = facts(&state, owner.as_str()).await?;
    let (mail_server, mailboxes) = match &facts.server {
        Some(server) => {
            let imap = mail::mail_server_endpoints(server).0;
            let shown = shown_mailboxes(&state, &user, &owner, &imap, &facts).await?;
            (
                Some(LinkMailServerView {
                    host: imap.host.clone(),
                    port: imap.port,
                }),
                shown,
            )
        }
        None => (None, Vec::new()),
    };
    Ok(Json(MailboxLinkResponse {
        address: user.email.clone(),
        administrator: user.role == Role::Administrator,
        mail_server,
        allowed_domains: facts.allowed_domains.clone(),
        can_link: password_session(&current),
        mailboxes,
    }))
}

/// Link Your Mailbox: checks the password with the Mail Server and links the
/// mailbox. See the module docs for the order of checks.
#[utoipa::path(
    post,
    path = "/account/mailbox",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = LinkMailboxRequest,
    responses(
        (status = 200, description = "Linked; the password is stored encrypted", body = LinkMailboxResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: this session was not signed in with the WeMailIt password; `csrf_rejected`", body = ApiError),
        (status = 409, description = "`conflict`: no Mail Server, a mailbox is already linked, the address is another person's WeMailIt address, or another window is changing the mailbox", body = ApiError),
        (status = 422, description = "`validation_failed` (`email`: `invalid`, `domain_not_allowed`, `not_own_address`; `password`: `required`) or `mail_authentication_failed` (wrong password)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // the steps in the module docs, in order
pub async fn link_mailbox(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<LinkMailboxRequest>,
) -> ApiResult<Json<LinkMailboxResponse>> {
    require_password_session(&current, "Link your mailbox")?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let owner = mail::owner_of(&user.public_id)?;
    let facts = facts(&state, owner.as_str()).await?;
    let Some(server) = facts.server.clone() else {
        return Err(conflict(
            "Your administrator has not set up a mail server yet. Nothing was saved.",
        ));
    };
    let Some(email) = normalize_email(&body.email) else {
        return Err(field_error("email", "invalid", "Enter an email address."));
    };
    if !domain_allowed(&email, &facts.allowed_domains) {
        return Err(field_error(
            "email",
            "domain_not_allowed",
            &format!(
                "This server links mailboxes at {} only.",
                facts.allowed_domains.join(", ")
            ),
        ));
    }
    if user.role == Role::Administrator && !same_address(&email, &user.email) {
        return Err(field_error(
            "email",
            "not_own_address",
            "Administrators can link only the mailbox with their own WeMailIt address.",
        ));
    }
    if body.password.expose().is_empty() {
        return Err(field_error(
            "password",
            "required",
            "Enter the mailbox password.",
        ));
    }
    let _guard = OwnerGuard::take(&state, owner.as_str())?;
    let checked = mail::account_config(&server, &email, &user.name);
    if !shown_mailboxes(&state, &user, &owner, &checked.imap, &facts)
        .await?
        .is_empty()
    {
        return Err(conflict(
            "You already have a linked mailbox. More mailboxes later, with the same form.",
        ));
    }

    check_password(&state, ip, &user, &checked.imap, &email, &body.password).await?;

    // Accepted: only now is the address compared with other people's.
    let (uid, lookup) = (user.id, email.clone());
    let taken = state
        .db()
        .call(move |c| store::links::address_of_another_person(c, uid, &lookup))
        .await?;
    let ip_text = ip.to_string();
    if taken {
        let (u, ipt) = (user.clone(), ip_text.clone());
        let now = state.clock().now();
        state
            .db()
            .call(move |c| {
                audit_self(
                    c,
                    &u,
                    &ipt,
                    "mail.mailbox_link_refused",
                    serde_json::json!({ "reason": "another_person" }),
                    now,
                )
            })
            .await?;
        return Err(conflict(
            "This mailbox belongs to another WeMailIt account. Nothing was saved.",
        ));
    }

    // The account as the Mail Server is stored now (a changed server since the
    // check stores nothing).
    let Some(config) =
        super::mailbox_login::current_account_config(&state, &checked, &email, &user.name).await
    else {
        return Err(unreachable());
    };
    let handle = state
        .engine()
        .for_owner(owner.clone())
        .restricted_to_imap(&config.imap.fingerprint());
    let all = handle
        .accounts()
        .await
        .map_err(|e| super::mail::mail_error(&e))?;
    let earlier = all.into_iter().find(|a| {
        same_address(&a.config.email, &config.email)
            && a.config.imap == config.imap
            && a.config.smtp == config.smtp
            && facts.hidden.contains(&a.id.0)
    });
    let secret = Secret::new(body.password.expose().to_owned());
    let account = match earlier {
        Some(a) => {
            handle
                .set_password(a.id, secret)
                .await
                .map_err(|e| store_error(&e))?;
            if a.config.filters != config.filters {
                handle
                    .set_filter_server(a.id, config.filters.clone())
                    .await
                    .map_err(|e| store_error(&e))?;
            }
            a.id
        }
        None => {
            handle
                .add_account(config.clone(), secret)
                .await
                .map_err(|e| store_error(&e))?
                .id
        }
    };
    let now = state.clock().now();
    let (u, o, e, ipt) = (
        user.clone(),
        owner.as_str().to_owned(),
        email.clone(),
        ip_text,
    );
    let shown_again = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let again = store::links::mark_linked(&tx, &o, account.0, &u, &e, now)?;
            audit_self(
                &tx,
                &u,
                &ipt,
                "mail.mailbox_linked",
                serde_json::json!({
                    "account": account.0,
                    "shownAgain": again,
                    "administrator": u.role == Role::Administrator,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(again)
        })
        .await?;
    state.stop_background_sync_of(&user.public_id);
    let passwords = vec![account.0];
    Ok(Json(LinkMailboxResponse {
        mailbox: view(&user, account.0, &email, &passwords, Some(now)),
        shown_again,
    }))
}

/// The person's shown account `raw` at the Mail Server, with the server.
async fn own_shown_account(
    state: &AppState,
    user: &User,
    raw: &str,
) -> ApiResult<(wemailit_core::OwnerId, wemailit_core::Account, Facts)> {
    let id = super::mail::parse_id(raw)?;
    let owner = mail::owner_of(&user.public_id)?;
    let facts = facts(state, owner.as_str()).await?;
    if facts.hidden.contains(&id) {
        return Err(not_found());
    }
    let account = state
        .engine()
        .for_owner(owner.clone())
        .accounts()
        .await
        .map_err(|e| super::mail::mail_error(&e))?
        .into_iter()
        .find(|a| a.id.0 == id)
        .ok_or_else(not_found)?;
    Ok((owner, account, facts))
}

/// Replace Password: checks the new password with the Mail Server and stores it.
#[utoipa::path(
    put,
    path = "/account/mailbox/{accountId}/password",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "The mail account id")),
    request_body = ReplaceMailboxPasswordRequest,
    responses(
        (status = 204, description = "The new password is stored encrypted"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: this session was not signed in with the WeMailIt password; `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: not a shown mailbox of yours at the Mail Server", body = ApiError),
        (status = 409, description = "`conflict`: another window is changing the mailbox", body = ApiError),
        (status = 422, description = "`validation_failed` (`password`: `required`) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
    )
)]
pub async fn replace_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(account_id): Path<String>,
    ApiJson(body): ApiJson<ReplaceMailboxPasswordRequest>,
) -> ApiResult<StatusCode> {
    require_password_session(&current, "Replace the mailbox password")?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let (owner, account, facts) = own_shown_account(&state, &user, &account_id).await?;
    let Some(server) = facts.server.as_ref() else {
        return Err(not_found());
    };
    let imap = mail::mail_server_endpoints(server).0;
    if account.config.imap != imap {
        return Err(not_found());
    }
    if body.password.expose().is_empty() {
        return Err(field_error(
            "password",
            "required",
            "Enter the mailbox password.",
        ));
    }
    let _guard = OwnerGuard::take(&state, owner.as_str())?;
    check_password(
        &state,
        ip,
        &user,
        &imap,
        &account.config.email,
        &body.password,
    )
    .await?;
    state
        .engine()
        .for_owner(owner.clone())
        .restricted_to_imap(&imap.fingerprint())
        .set_password(account.id, Secret::new(body.password.expose().to_owned()))
        .await
        .map_err(|e| store_error(&e))?;
    let now = state.clock().now();
    let (u, ipt, id) = (user.clone(), ip.to_string(), account.id.0);
    state
        .db()
        .call(move |c| {
            audit_self(
                c,
                &u,
                &ipt,
                "mail.password_replaced",
                serde_json::json!({ "account": id }),
                now,
            )
        })
        .await?;
    state.stop_background_sync_of(&user.public_id);
    Ok(StatusCode::NO_CONTENT)
}

/// Unlink: removes the link and the stored password; the mail on the server is
/// untouched and the downloaded copy is kept hidden (shown again on a new
/// link). The person stays signed in.
#[utoipa::path(
    post,
    path = "/account/mailbox/{accountId}/unlink",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "The mail account id")),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session; `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: not a shown mailbox of yours", body = ApiError),
        (status = 409, description = "`conflict`: another window is changing the mailbox", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn unlink_mailbox(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(account_id): Path<String>,
) -> ApiResult<StatusCode> {
    require_standard_session(&current)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let (owner, account, _) = own_shown_account(&state, &user, &account_id).await?;
    let _guard = OwnerGuard::take(&state, owner.as_str())?;
    // The background sync of the person stops first: nothing uses the
    // password while it is removed.
    state.stop_background_sync_of(&user.public_id);
    let handle = state.engine().for_owner(owner.clone());
    for kind in [SecretKind::ImapPassword, SecretKind::SmtpPassword] {
        handle
            .remove_password(account.id, kind)
            .await
            .map_err(|e| super::mail::mail_error(&e))?;
    }
    let now = state.clock().now();
    let (u, o, ipt, email, id) = (
        user.clone(),
        owner.as_str().to_owned(),
        ip.to_string(),
        account.config.email.clone(),
        account.id.0,
    );
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if store::links::mark_unlinked(&tx, &o, id, &u, &email, now)? {
                audit_self(
                    &tx,
                    &u,
                    &ipt,
                    "mail.mailbox_unlinked",
                    serde_json::json!({ "account": id }),
                    now,
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    state.stop_background_sync_of(&user.public_id);
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Sign-In Methods
// ---------------------------------------------------------------------------

/// Settings → Sign-In Methods: how the person can sign in.
#[utoipa::path(
    get,
    path = "/account/sign-in-methods",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "The person's sign-in methods", body = SignInMethodsResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn sign_in_methods(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<SignInMethodsResponse>> {
    let user = current.session.user.clone();
    let owner = mail::owner_of(&user.public_id)?;
    let uid = user.id;
    let (settings, providers, links, has_password) = state
        .db()
        .call(move |c| {
            let providers = store::providers(c)?
                .into_iter()
                .map(|p| {
                    let usable = store::secret_exists(c, &store::sso_secret_name(&p.public_id))?;
                    Ok((p, usable))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok((
                store::sign_in(c)?,
                providers,
                store::links::own_sso_links(c, uid)?,
                store::password_facts(c, uid)?.0.is_some(),
            ))
        })
        .await?;
    let facts = facts(&state, owner.as_str()).await?;
    let linked_mailbox = match &facts.server {
        Some(server) => {
            let imap = mail::mail_server_endpoints(server).0;
            shown_mailboxes(&state, &user, &owner, &imap, &facts)
                .await?
                .into_iter()
                .next()
                .map(|m| m.email)
        }
        None => None,
    };
    let sso_on = settings.as_ref().is_some_and(|s| s.sso_enabled);
    let providers = providers
        .into_iter()
        .filter_map(|(p, usable)| {
            let link = links.iter().find(|l| l.provider_id == p.public_id);
            (link.is_some() || (sso_on && usable)).then(|| OwnSsoProviderView {
                id: p.public_id.clone(),
                name: p.button_name.clone(),
                linked: link.is_some(),
                linked_at: link.map(|l| l.created_at),
                last_used_at: link.and_then(|l| l.last_used_at),
            })
        })
        .collect();
    Ok(Json(SignInMethodsResponse {
        address: user.email.clone(),
        administrator: user.role == Role::Administrator,
        has_password,
        password_sign_in_on: settings.as_ref().is_some_and(|s| s.local.enabled),
        mailbox_login_on: settings.as_ref().is_some_and(|s| s.mailbox.enabled),
        linked_mailbox,
        sso_on,
        administrators_may_use_sso: settings.is_some_and(|s| s.sso_allow_administrators),
        can_link: password_session(&current),
        providers,
    }))
}

/// Link single sign-on: after Confirm It Is You, sends the browser to the
/// provider (the answer carries the flow cookie); the callback links.
#[utoipa::path(
    post,
    path = "/account/sso/{providerId}/link",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "The provider id")),
    responses(
        (status = 200, description = "Go to `url`; the callback comes back to `/settings/sign-in-methods?sso=linked` or `?sso=link_failed&why=mismatch|taken|administrator|failed`", body = SsoLinkStartResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`confirm_required`; `forbidden`: not signed in with the WeMailIt password, or an administrator while administrators do not use single sign-on; `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: single sign-on is off or the provider cannot be used", body = ApiError),
        (status = 409, description = "`conflict`: already linked to this provider", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`internal`: the provider could not be reached", body = ApiError),
    )
)]
pub async fn sso_link(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
) -> ApiResult<Response> {
    require_password_session(&current, "Link single sign-on")?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::SsoSelfLink, &user)?;
    let now = state.clock().now();
    let (pid, uid) = (provider_id.clone(), user.id);
    let (settings, provider, linked) = state
        .db()
        .call(move |c| {
            let p = store::providers(c)?
                .into_iter()
                .find(|p| p.public_id == pid);
            let p = match p {
                Some(p) if store::secret_exists(c, &store::sso_secret_name(&p.public_id))? => {
                    Some(p)
                }
                _ => None,
            };
            let linked = store::links::own_sso_links(c, uid)?
                .iter()
                .any(|l| l.provider_id == pid);
            Ok((store::sign_in(c)?, p, linked))
        })
        .await?;
    let Some(provider) = provider.filter(|_| settings.as_ref().is_some_and(|s| s.sso_enabled))
    else {
        return Err(not_found());
    };
    if user.role == Role::Administrator && !settings.is_some_and(|s| s.sso_allow_administrators) {
        return Err(forbidden(
            "Administrators do not use single sign-on on this server. Sign in with your WeMailIt password.",
        ));
    }
    if linked {
        return Err(conflict("Your account is already linked to this provider."));
    }
    super::account::require_proof(&current, now)?;
    let link = crate::oidc::SelfLink {
        user_id: user.id,
        session: current.token_hash,
    };
    let (url, flow_cookie) = super::oidc::begin_self_link(&state, &provider, ip, link)
        .await
        .map_err(|reason| {
            tracing::warn!(reason, "single sign-on self-link could not start");
            AppError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Internal,
                "The sign-in provider could not be reached. Nothing was changed. Try again later.",
            )
        })?;
    let mut res = Json(SsoLinkStartResponse { url }).into_response();
    res.headers_mut().append(header::SET_COOKIE, flow_cookie);
    Ok(res)
}

/// Unlink single sign-on: Sign In With the provider no longer opens this
/// account and the sessions signed in with it end now.
#[utoipa::path(
    post,
    path = "/account/sso/{providerId}/unlink",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "The provider id")),
    responses(
        (status = 204, description = "Unlinked; its sessions ended"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session; `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: not linked to this provider", body = ApiError),
        (status = 409, description = "`conflict`: it is your only way to sign in", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn sso_unlink(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
) -> ApiResult<StatusCode> {
    require_standard_session(&current)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::SsoSelfLink, &user)?;
    let now = state.clock().now();
    let (u, ipt) = (user.clone(), ip.to_string());
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let links = store::links::own_sso_links(&tx, u.id)?;
            if !links.iter().any(|l| l.provider_id == provider_id) {
                return Ok(Err(not_found()));
            }
            let settings = store::sign_in(&tx)?;
            let password = settings.as_ref().is_some_and(|s| s.local.enabled)
                && store::password_facts(&tx, u.id)?.0.is_some();
            let other_link = settings.as_ref().is_some_and(|s| s.sso_enabled)
                && links.iter().any(|l| l.provider_id != provider_id);
            if !password && !other_link {
                return Ok(Err(conflict(
                    "This is your only way to sign in. Set a WeMailIt password first, or ask your administrator.",
                )));
            }
            let ended = store::remove_sso_link(&tx, &provider_id, u.id, now)?.unwrap_or(0);
            audit_self(
                &tx,
                &u,
                &ipt,
                "sso.self_unlinked",
                serde_json::json!({ "provider": provider_id, "sessionsEnded": ended }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await?;
    outcome?;
    Ok(StatusCode::NO_CONTENT)
}
