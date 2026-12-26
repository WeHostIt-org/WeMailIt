//! Account Security: the signed-in person's own two-step verification, trusted
//! browsers and sessions, and "Confirm It Is You".
//!
//! # Confirm It Is You
//!
//! Opening somebody else's mail or account, changing how you sign in, and
//! changing who can sign in at all need a proof made in **this session** within
//! the last [`crate::two_step::CONFIRM_SECONDS`] (8 hours). The proof is a time
//! stored on the session row (`sessions.confirmed_until`), so it cannot be
//! carried to another session. Signing in counts as one when it proved at least
//! what is asked here ([`crate::two_step::sign_in_confirms_until`]); changing the
//! password keeps the session's proof. Later, what confirms depends on how the
//! session was signed in and whether the person has two-step verification on:
//!
//! | Session                                         | Confirm with                    |
//! |-------------------------------------------------|---------------------------------|
//! | Single sign-on                                  | a new sign-in at the provider, or a code with two-step on |
//! | Any other, two-step on                          | a code or a recovery code       |
//! | WeMailIt password, recovery sign-in             | the WeMailIt password           |
//! | Mailbox Login, the person has a WeMailIt password | the WeMailIt password         |
//! | Mailbox Login, no WeMailIt password             | the mailbox password            |
//! | Google, two-step off                            | not possible (it does not say when people signed in) |
//!
//! Outside single sign-on a password alone never confirms while two-step
//! verification is on. Replacing or turning off the person's own authenticator
//! app, and making new recovery codes (which would stand in for it), need a code
//! or recovery code typed in the last 5 minutes, whatever else confirmed
//! (`require_code_proof`).
//!
//! Wrong passwords count towards the person's password-change lock; wrong codes
//! and recovery codes towards the person's two-step lock (shared with sign-in).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn as Connection;

use super::auth::{verify_own_password, CurrentSession, SessionMethod};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{cookie, ApiJson, ClientIp};
use super::mailbox_login::{check_own_mailbox_password, checks_busy, MailboxCheck};
use super::two_step::{
    code_accepted, code_not_checked, code_refused, confirm_set_up_in, reserve_code_attempt,
    start_set_up_in, trusted_cookie, use_recovery_code_in, verify_code_in, CodeOutcome,
    EmptyRequest, RecoveryCodesResponse, SetUpOutcome, TwoStepSetupResponse,
};
use crate::crypto::hash_token;
use crate::settings::{Errors, SecretString, TwoStepPolicy, GOOGLE_ISSUER};
use crate::store::{self, NewAudit, Role, SecondStep, SessionKind, User};
use crate::throttle::Scope;
use crate::two_step::{self as ts, FirstStep};
use crate::AppState;

/// `403 confirm_required` unless this session confirmed it is you, or was
/// signed in, within [`ts::CONFIRM_SECONDS`].
pub(crate) fn require_proof(current: &CurrentSession, now: i64) -> ApiResult<()> {
    if current.session.confirmed_until > now {
        Ok(())
    } else {
        Err(AppError::confirm_required())
    }
}

/// Changing the person's own authenticator app or recovery codes: with an app, a
/// code or recovery code typed in this session within
/// [`ts::CODE_CONFIRM_SECONDS`] (else `403 confirm_code_required`), so a
/// computer left signed in cannot take the app away from its owner; without an
/// app, [`require_proof`].
async fn require_code_proof(state: &AppState, current: &CurrentSession, now: i64) -> ApiResult<()> {
    let uid = current.session.user.id;
    let has_app = state
        .db()
        .call(move |c| Ok(store::two_step_credential(c, uid)?.is_some()))
        .await?;
    if !has_app {
        return require_proof(current, now);
    }
    if current.session.code_confirmed_until > now {
        Ok(())
    } else {
        Err(AppError::confirm_code_required())
    }
}

fn audit_self(
    conn: &Connection,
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

fn not_found(what: &str) -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        format!("No such {what}."),
    )
}

fn conflict(message: &str) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

/// The policy and the administrator's two-step settings.
fn policy_and_settings(
    conn: &Connection,
) -> anyhow::Result<(TwoStepPolicy, store::TwoStepSettings)> {
    let policy = store::sign_in(conn)?.map_or_else(crate::settings::TwoStepPolicy::default, |s| {
        s.local.two_step_policy
    });
    Ok((policy, store::two_step_settings(conn)?))
}

/// How a person normally signs in.
fn usual_first_step(conn: &Connection, user_id: i64) -> anyhow::Result<FirstStep> {
    let (changed_at, origin) = store::password_facts(conn, user_id)?;
    Ok(ts::usual_first_step(
        changed_at.is_some(),
        origin.as_deref(),
    ))
}

// ---------------------------------------------------------------------------
// GET /account/security
// ---------------------------------------------------------------------------

/// What confirms "Confirm It Is You" in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmKind {
    /// The WeMailIt password (two-step verification off; also for a Mailbox
    /// Login session of a person who has a WeMailIt password).
    Password,
    /// A code from the authenticator app or a recovery code (whenever two-step
    /// verification is on).
    Code,
    /// The mailbox password (Mailbox Login without two-step verification, for a
    /// person without a WeMailIt password).
    MailboxPassword,
    /// Signing in again at the single sign-on provider (`POST
    /// /account/confirm/provider`); with two-step verification on, a code too.
    Provider,
    /// Not possible in this session (single sign-on with a provider that does
    /// not say when people signed in, without two-step verification).
    Unavailable,
}

/// What confirms "Confirm It Is You" (see the module docs): the provider for a
/// single sign-on session where it can (`provider`), else a code whenever
/// two-step verification is on, else the strongest password the session can
/// give.
fn confirm_kind(
    method: &str,
    provider: bool,
    two_step_enabled: bool,
    has_password: bool,
) -> ConfirmKind {
    if provider {
        return ConfirmKind::Provider;
    }
    if two_step_enabled {
        return ConfirmKind::Code;
    }
    match FirstStep::of_method(method) {
        FirstStep::Local | FirstStep::Recovery => ConfirmKind::Password,
        FirstStep::Mailbox if has_password => ConfirmKind::Password,
        FirstStep::Mailbox => ConfirmKind::MailboxPassword,
        FirstStep::SingleSignOn => ConfirmKind::Unavailable,
    }
}

/// The provider this session was signed in with, when signing in there again
/// can confirm it is you: single sign-on is on, the provider is set up, and it
/// says when somebody signed in (Google does not).
fn confirm_provider(
    conn: &Connection,
    method: &str,
) -> anyhow::Result<Option<store::StoredProvider>> {
    if !store::sign_in(conn)?.is_some_and(|s| s.sso_enabled) {
        return Ok(None);
    }
    let Some(p) = store::providers(conn)?
        .into_iter()
        .find(|p| store::session_method_sso(&p.public_id) == method)
    else {
        return Ok(None);
    };
    let usable = p.issuer != GOOGLE_ISSUER
        && store::secret_exists(conn, &store::sso_secret_name(&p.public_id))?;
    Ok(usable.then_some(p))
}

/// Whether this session can confirm it is you at all.
pub(super) async fn can_confirm(state: &AppState, current: &CurrentSession) -> ApiResult<bool> {
    let method = current.session.method.clone();
    if current.session.user.two_step_enabled
        || FirstStep::of_method(&method) != FirstStep::SingleSignOn
    {
        return Ok(true);
    }
    Ok(state
        .db()
        .call(move |c| Ok(confirm_provider(c, &method)?.is_some()))
        .await?)
}

/// Whether the person has a WeMailIt password.
async fn has_password(state: &AppState, user_id: i64) -> ApiResult<bool> {
    Ok(state
        .db()
        .call(move |c| Ok(store::password_facts(c, user_id)?.0.is_some()))
        .await?)
}

/// Which password the person has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PasswordKind {
    /// A WeMailIt password (can be changed here).
    Wemailit,
    /// The mailbox password (changed at the mail provider).
    Mailbox,
    /// Single sign-on (changed at the identity provider).
    SingleSignOn,
}

/// The person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUser {
    /// Full name.
    pub name: String,
    /// Email address.
    pub email: String,
    /// Role.
    pub role: Role,
}

/// This session.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecuritySession {
    /// How it was signed in.
    pub method: SessionMethod,
    /// `standard` or `recovery`.
    pub kind: SessionKind,
}

/// A trusted browser of the person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustedBrowserView {
    /// Opaque id (for `DELETE /account/trusted-browsers/{browserId}`).
    pub id: String,
    /// Browser label, e.g. "Firefox On Linux".
    pub label: String,
    /// When it was trusted.
    pub created_at: i64,
    /// When the trust ends (30 days after `createdAt`).
    pub expires_at: i64,
    /// When it last skipped the code.
    pub last_used_at: Option<i64>,
    /// This is the browser making the request.
    pub this_browser: bool,
}

/// The person's two-step verification.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
#[serde(rename_all = "camelCase")]
pub struct TwoStepView {
    /// It is on.
    pub enabled: bool,
    /// When it was turned on (or the app last replaced).
    pub enabled_at: Option<i64>,
    /// When a code was last accepted.
    pub last_used_at: Option<i64>,
    /// The policy requires it for this person: it cannot be turned off.
    pub required: bool,
    /// The second step is asked after the way this session was signed in.
    pub asked_after_this_sign_in: bool,
    /// Unused recovery codes, `null` when off.
    pub recovery_codes_left: Option<i64>,
    /// The administrator allows trusted browsers.
    pub trusted_browsers_allowed: bool,
    /// Trusted browsers, newest first.
    pub trusted_browsers: Vec<TrustedBrowserView>,
}

/// The person's password.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordView {
    /// Which password.
    pub kind: PasswordKind,
    /// When the WeMailIt password was last changed.
    pub changed_at: Option<i64>,
}

/// One of the person's sessions. Never includes tokens or hashes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    /// Opaque id (for `DELETE /account/sessions/{sessionId}`).
    pub id: String,
    /// Browser label.
    pub label: String,
    /// This is the session making the request.
    pub current: bool,
    /// `standard` or `recovery`.
    pub kind: SessionKind,
    /// How it was signed in.
    pub method: SessionMethod,
    /// Its second step.
    pub second_step: SecondStep,
    /// Signed in with a passkey (its method is `local_accounts`, the passkey's
    /// root; passkeys.html, D7).
    pub passkey: bool,
    /// Sign-in time.
    pub created_at: i64,
    /// Last activity (recorded at most once a minute).
    pub last_seen_at: i64,
    /// Client address at sign-in.
    pub client_ip: Option<String>,
}

/// "Confirm It Is You" in this session.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmView {
    /// What confirms.
    pub kind: ConfirmKind,
    /// The button name of the provider to sign in at again (`kind` is
    /// `provider`).
    pub provider_name: Option<String>,
    /// A code from the authenticator app, or a recovery code, confirms too:
    /// two-step verification is on.
    pub code_offered: bool,
    /// Until when a typed code lasts for changing the authenticator app and
    /// recovery codes, `null` when there is none.
    pub code_confirmed_until: Option<i64>,
    /// Until when the current proof lasts, `null` when there is none.
    pub confirmed_until: Option<i64>,
    /// A passkey or security key can confirm too (`POST
    /// /account/confirm/passkey/begin`): the person has a usable key and the
    /// administrator allows keys as the second step (passkeys.html, D14).
    pub passkey_offered: bool,
}

/// Everything on Account Security.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountSecurityResponse {
    /// The person.
    pub user: SecurityUser,
    /// This session.
    pub session: SecuritySession,
    /// The server's two-step policy.
    pub policy: TwoStepPolicy,
    /// Two-step verification.
    pub two_step: TwoStepView,
    /// The password.
    pub password: PasswordView,
    /// Live sessions: this one first, then newest first.
    pub sessions: Vec<SessionView>,
    /// "Confirm It Is You".
    pub confirm: ConfirmView,
}

/// The signed-in person's security overview.
#[utoipa::path(
    get,
    path = "/account/security",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "Account Security", body = AccountSecurityResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one answer, gathered in one read
pub async fn security(
    State(state): State<AppState>,
    headers: HeaderMap,
    current: CurrentSession,
) -> ApiResult<Json<AccountSecurityResponse>> {
    let now = state.clock().now();
    let this_browser = cookie(&headers, trusted_cookie(&state).name).map(|t| hash_token(&t));
    let user = current.session.user.clone();
    let uid = user.id;
    let rp_id = super::passkeys::relying_party(&state).map(|rp| rp.id);
    let method = current.session.method.clone();
    let (policy, settings, cred, left, browsers, sessions, facts, first, key_confirms, provider) =
        state
            .db()
            .call(move |c| {
                let (policy, settings) = policy_and_settings(c)?;
                let facts = store::password_facts(c, uid)?;
                let key_confirms = store::passkeys::settings(c)?.second_step
                    && store::passkeys::has_usable_key(c, uid, rp_id.as_deref())?;
                Ok((
                    policy,
                    settings,
                    store::two_step_credential(c, uid)?,
                    store::recovery_codes_left(c, uid)?,
                    store::user_trusted_browsers(c, uid, now)?,
                    store::user_sessions(c, uid, now)?,
                    facts.clone(),
                    ts::usual_first_step(facts.0.is_some(), facts.1.as_deref()),
                    key_confirms,
                    confirm_provider(c, &method)?.map(|p| p.button_name),
                ))
            })
            .await?;
    // The stored fact (D9): on with keys only, or with recovery codes only.
    let enabled = user.two_step_enabled;
    let session_first = FirstStep::of_method(&current.session.method);
    let mut sessions: Vec<SessionView> = sessions
        .into_iter()
        .map(|s| SessionView {
            current: s.token_hash.as_slice() == current.token_hash.as_slice(),
            id: s.public_id,
            label: s.label,
            kind: s.kind,
            method: SessionMethod::of(&s.method),
            second_step: s.second_step,
            passkey: s.first_step == store::passkeys::first_step::PASSKEY,
            created_at: s.created_at,
            last_seen_at: s.last_seen_at,
            client_ip: s.client_ip,
        })
        .collect();
    // This one first; the rest stay newest first.
    sessions.sort_by_key(|s| !s.current);
    let password_kind = match first {
        FirstStep::Local | FirstStep::Recovery => PasswordKind::Wemailit,
        FirstStep::Mailbox => PasswordKind::Mailbox,
        FirstStep::SingleSignOn => PasswordKind::SingleSignOn,
    };
    Ok(Json(AccountSecurityResponse {
        user: SecurityUser {
            name: user.name.clone(),
            email: user.email.clone(),
            role: user.role,
        },
        session: SecuritySession {
            method: SessionMethod::of(&current.session.method),
            kind: current.session.kind,
        },
        policy,
        two_step: TwoStepView {
            enabled,
            enabled_at: cred.as_ref().map(|c| c.created_at),
            last_used_at: cred.as_ref().and_then(|c| c.last_used_at),
            required: ts::required_by_policy(policy, &settings, user.role, first).is_some(),
            asked_after_this_sign_in: ts::asks_after(&settings, session_first),
            recovery_codes_left: enabled.then_some(left),
            trusted_browsers_allowed: settings.allow_trusted_browsers,
            trusted_browsers: browsers
                .into_iter()
                .map(|b| TrustedBrowserView {
                    this_browser: this_browser
                        .is_some_and(|h| h.as_slice() == b.token_hash.as_slice()),
                    id: b.public_id,
                    label: b.label,
                    created_at: b.created_at,
                    expires_at: b.expires_at,
                    last_used_at: b.last_used_at,
                })
                .collect(),
        },
        password: PasswordView {
            kind: password_kind,
            changed_at: facts.0,
        },
        sessions,
        confirm: ConfirmView {
            kind: confirm_kind(
                &current.session.method,
                provider.is_some(),
                enabled,
                facts.0.is_some(),
            ),
            provider_name: provider,
            code_offered: enabled,
            code_confirmed_until: (current.session.code_confirmed_until > now)
                .then_some(current.session.code_confirmed_until),
            confirmed_until: (current.session.confirmed_until > now)
                .then_some(current.session.confirmed_until),
            passkey_offered: key_confirms,
        },
    }))
}

// ---------------------------------------------------------------------------
// POST /account/confirm
// ---------------------------------------------------------------------------

/// The password or code that confirms it is you. Send exactly the one
/// `GET /account/security` asks for (`confirm.kind`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmRequest {
    /// The WeMailIt password (`password`) or mailbox password
    /// (`mailbox_password`).
    #[serde(default)]
    #[schema(value_type = Option<String>, format = Password, write_only)]
    pub password: Option<SecretString>,
    /// A code from the authenticator app, or a recovery code (`code`; a
    /// recovery code is used up).
    #[serde(default)]
    #[schema(value_type = Option<String>, write_only)]
    pub code: Option<SecretString>,
}

/// Until when the new proof lasts.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmResponse {
    /// Unix seconds; 8 hours from now.
    pub confirmed_until: i64,
}

fn wrong_field(field: &str, message: &str) -> AppError {
    let mut e = Errors::default();
    e.add(field, "incorrect", message);
    AppError::validation(e.into_vec())
}

fn missing_field(field: &str) -> AppError {
    let mut e = Errors::default();
    e.add(field, "required", "This is required to confirm it is you.");
    AppError::validation(e.into_vec())
}

/// Confirm it is you, for the sensitive changes of the next 8 hours in this
/// session. A code also allows changing the authenticator app and the recovery
/// codes for 5 minutes.
#[utoipa::path(
    post,
    path = "/account/confirm",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = ConfirmRequest,
    responses(
        (status = 200, description = "Confirmed for 8 hours in this session", body = ConfirmResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`conflict`: this session cannot confirm (single sign-on without two-step verification: use `POST /account/confirm/provider`; or the mail server that checked the mailbox password is no longer the one that checks them)", body = ApiError),
        (status = 422, description = "`validation_failed` (`password`: `incorrect` or `required`; `code`: `required`), `invalid_code` (a wrong code or recovery code) or `code_already_used`", body = ApiError),
        (status = 429, description = "`rate_limited`: locked after wrong passwords or codes, or the server is busy", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`: the mail server could not check the mailbox password", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one branch per kind of proof, as in the module docs table
pub async fn confirm(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<ConfirmRequest>,
) -> ApiResult<Json<ConfirmResponse>> {
    let now = state.clock().now();
    let user = current.session.user.clone();
    let ip_text = ip.to_string();
    // A code sent by a session that confirms at its provider is checked too.
    let kind = confirm_kind(
        &current.session.method,
        false,
        user.two_step_enabled,
        has_password(&state, user.id).await?,
    );
    let method = match kind {
        ConfirmKind::Unavailable | ConfirmKind::Provider => {
            return Err(conflict(
                "This session confirms by signing in again at its sign-in provider.",
            ))
        }
        ConfirmKind::Password => {
            let password = body.password.ok_or_else(|| missing_field("password"))?;
            if !verify_own_password(&state, &user, &password, now).await? {
                return Err(wrong_field("password", "The password is incorrect."));
            }
            "password"
        }
        ConfirmKind::MailboxPassword => {
            let password = body.password.ok_or_else(|| missing_field("password"))?;
            confirm_mailbox_password(&state, &current, ip, &password, now).await?;
            "mailbox_password"
        }
        ConfirmKind::Code => {
            let code = body.code.ok_or_else(|| missing_field("code"))?;
            check_own_code(&state, &user, &ip_text, code, now).await?
        }
    };
    let until = now + ts::CONFIRM_SECONDS;
    let hash = current.token_hash;
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            store::set_session_confirmed_until(&tx, &hash, until)?;
            if kind == ConfirmKind::Code {
                store::set_session_code_confirmed_until(
                    &tx,
                    &hash,
                    now + ts::CODE_CONFIRM_SECONDS,
                )?;
            }
            audit_self(
                &tx,
                &user,
                &ip_text,
                "account.confirmed",
                serde_json::json!({ "with": method }),
                now,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(Json(ConfirmResponse {
        confirmed_until: until,
    }))
}

/// Where to sign in again.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmProviderResponse {
    /// The provider's address, to open in a window of its own.
    pub url: String,
}

/// Confirm it is you by signing in again at the single sign-on provider of this
/// session.
///
/// Open `url` in a window of its own (this answer carries the flow cookie). The
/// provider is told to ask for a new sign-in; the window comes back to
/// `/confirmed?result=confirmed`, `other_person`, `not_new`,
/// `no_access` (the person left a group that gave access) or `failed`. Only a
/// sign-in newer than this request, by the same person at the same provider, in
/// the browser of this session counts; then this session is confirmed for 8
/// hours.
#[utoipa::path(
    post,
    path = "/account/confirm/provider",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = EmptyRequest,
    responses(
        (status = 200, description = "Where to sign in again", body = ConfirmProviderResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`conflict`: this session was not signed in with a provider that can confirm", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`internal`: the provider could not be reached", body = ApiError),
    )
)]
pub async fn confirm_with_provider(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(_empty): ApiJson<EmptyRequest>,
) -> ApiResult<Response> {
    let user = &current.session.user;
    super::links::throttle_hit(&state, Scope::SsoSelfLink, user)?;
    let method = current.session.method.clone();
    let provider = state
        .db()
        .call(move |c| confirm_provider(c, &method))
        .await?
        .ok_or_else(|| conflict("This session cannot confirm it is you at a sign-in provider."))?;
    let starter = crate::oidc::Starter {
        user_id: user.id,
        session: current.token_hash,
    };
    let (url, flow_cookie) = super::oidc::begin_confirm(&state, &provider, ip, starter)
        .await
        .map_err(|reason| {
            tracing::warn!(reason, "confirming at the sign-in provider could not start");
            AppError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::Internal,
                "The sign-in provider could not be reached. Try again later.",
            )
        })?;
    let mut res = Json(ConfirmProviderResponse { url }).into_response();
    res.headers_mut().append(header::SET_COOKIE, flow_cookie);
    Ok(res)
}

/// Checks the person's own two-step code, or a recovery code (`XXXXX-XXXXX`,
/// used up), counted against the person's code lock as Confirm It Is You
/// counts it. Returns what confirmed: `code` or `recovery_code`.
pub(super) async fn check_own_code(
    state: &AppState,
    user: &User,
    ip_text: &str,
    code: SecretString,
    now: i64,
) -> ApiResult<&'static str> {
    let attempt = reserve_code_attempt(state, user.id, now)?;
    let st = state.clone();
    let u = user.clone();
    let ip_for_tx = ip_text.to_owned();
    let recovery = ts::normalize_recovery_code(code.expose()).is_some();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let o = if recovery {
                if use_recovery_code_in(&tx, st.keys(), &u, code.expose(), now)? {
                    let left = store::recovery_codes_left(&tx, u.id)?;
                    audit_self(
                        &tx,
                        &u,
                        &ip_for_tx,
                        "two_step.recovery_code_used",
                        serde_json::json!({ "recoveryCodesLeft": left, "signIn": false }),
                        now,
                    )?;
                    CodeOutcome::Accepted
                } else if !store::two_step_on(&tx, u.id)? {
                    // The stored fact (D9): a person whose second step is
                    // keys only still has recovery codes, and a wrong one
                    // counts against the lock (L3).
                    CodeOutcome::NotEnabled
                } else {
                    CodeOutcome::Wrong
                }
            } else {
                verify_code_in(&tx, st.keys(), &u, code.expose(), now)?
            };
            tx.commit()?;
            Ok(o)
        })
        .await?;
    match outcome {
        CodeOutcome::Accepted => code_accepted(state, &attempt, now),
        CodeOutcome::NotEnabled => {
            code_not_checked(state, &attempt, now);
            return Err(AppError::wrong_step());
        }
        CodeOutcome::AlreadyUsed => {
            code_refused(state, attempt, user, ip_text, now).await?;
            return Err(AppError::code_already_used());
        }
        CodeOutcome::Wrong => {
            code_refused(state, attempt, user, ip_text, now).await?;
            return Err(AppError::invalid_code());
        }
    }
    Ok(if recovery { "recovery_code" } else { "code" })
}

/// "Confirm It Is You" with the mailbox password: checked by the mail server that
/// checked it at sign-in, counted against the person's password-change lock.
async fn confirm_mailbox_password(
    state: &AppState,
    current: &CurrentSession,
    ip: std::net::IpAddr,
    password: &SecretString,
    now: i64,
) -> ApiResult<()> {
    let hash = current.token_hash;
    let origin = state
        .db()
        .call(move |c| store::session_origin(c, &hash))
        .await?;
    let Some(endpoint) = origin.and_then(|o| o.verified_endpoint) else {
        return Err(conflict(
            "The mail server this session was signed in with no longer checks mailbox passwords. Sign in again.",
        ));
    };
    let throttle = state.throttle();
    let policy = throttle.policies.password_change;
    let key = current.session.user.id.to_string();
    let reserved = throttle
        .reserve_failure(Scope::PasswordChange, &key, policy, now)
        .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))?;
    let checked =
        check_own_mailbox_password(state, ip, &current.session.user.email, password, &endpoint)
            .await;
    match checked {
        Ok(MailboxCheck::Accepted) => {
            throttle.success(Scope::PasswordChange, &key, now);
            Ok(())
        }
        Ok(MailboxCheck::Rejected) => Err(wrong_field(
            "password",
            "The mailbox password is incorrect.",
        )),
        Ok(MailboxCheck::Busy) => {
            throttle.release_failure(Scope::PasswordChange, &key, reserved, policy, now);
            Err(checks_busy())
        }
        Ok(MailboxCheck::Unavailable) => {
            throttle.release_failure(Scope::PasswordChange, &key, reserved, policy, now);
            Err(AppError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::MailServerUnavailable,
                "The mail server could not check the password. Try again later.",
            ))
        }
        Err(e) => {
            throttle.release_failure(Scope::PasswordChange, &key, reserved, policy, now);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Two-step verification
// ---------------------------------------------------------------------------

/// Start setting up an authenticator app: turning two-step verification on, or
/// replacing the app. Replacing it needs a code or recovery code typed into
/// "Confirm It Is You" within the last 5 minutes (`403 confirm_code_required`).
///
/// Returns a new secret; it changes nothing until it is confirmed with a code
/// (`POST /account/two-step/setup/confirm`) within 15 minutes, in this session.
#[utoipa::path(
    post,
    path = "/account/two-step/setup",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = EmptyRequest,
    responses(
        (status = 200, description = "The secret to add", body = TwoStepSetupResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, `confirm_required` or `confirm_code_required`", body = ApiError),
    )
)]
pub async fn start_setup(
    State(state): State<AppState>,
    current: CurrentSession,
    ApiJson(_empty): ApiJson<EmptyRequest>,
) -> ApiResult<Json<TwoStepSetupResponse>> {
    let now = state.clock().now();
    require_code_proof(&state, &current, now).await?;
    let st = state.clone();
    let hash = current.token_hash;
    let user = current.session.user;
    let body = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let out = start_set_up_in(
                &tx,
                st.keys(),
                &user,
                &hash,
                now,
                now + ts::ACCOUNT_SET_UP_SECONDS,
            )?;
            tx.commit()?;
            Ok(out)
        })
        .await?;
    Ok(Json(body))
}

/// The code that confirms the new app.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountConfirmSetupRequest {
    /// Six digits from the new app.
    #[schema(value_type = String, write_only, example = "123456")]
    pub code: SecretString,
}

/// The outcome of confirming the app.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountConfirmSetupResponse {
    /// Ten new recovery codes when two-step verification was just turned on
    /// (shown only here); `null` when the app was replaced (the codes are
    /// unchanged).
    pub recovery_codes: Option<Vec<String>>,
}

/// Confirm the new authenticator app with a code from it.
///
/// Turns two-step verification on (with new recovery codes), or replaces the app.
/// Either way every other session and pending sign-in of the person ends and
/// their trusted browsers are forgotten. Wrong codes count towards the person's
/// lock.
#[utoipa::path(
    post,
    path = "/account/two-step/setup/confirm",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = AccountConfirmSetupRequest,
    responses(
        (status = 200, description = "On, with the new app", body = AccountConfirmSetupResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`: no set-up was started in this session, or it expired", body = ApiError),
        (status = 422, description = "`invalid_code`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn confirm_setup(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<AccountConfirmSetupRequest>,
) -> ApiResult<Json<AccountConfirmSetupResponse>> {
    let now = state.clock().now();
    let user = current.session.user.clone();
    let attempt = reserve_code_attempt(&state, user.id, now)?;
    let st = state.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let u = user.clone();
    let ip_for_tx = ip_text.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let was_enabled = store::two_step_on(&tx, u.id)?;
            let had_app = store::two_step_credential(&tx, u.id)?.is_some();
            let out = confirm_set_up_in(&tx, st.keys(), &u, &hash, body.code.expose(), false, now)?;
            if let SetUpOutcome::Confirmed(_) = &out {
                // Turning it on or replacing the app ends every other session and
                // pending sign-in of the person (none of them proved the new
                // factor) and forgets the trusted browsers, like a password change.
                let ended = store::delete_other_user_sessions(&tx, u.id, &hash)?;
                let forgotten = store::delete_user_trusted_browsers(&tx, u.id)?;
                audit_self(
                    &tx,
                    &u,
                    &ip_for_tx,
                    if had_app {
                        "two_step.app_replaced"
                    } else if was_enabled {
                        "two_step.app_added"
                    } else {
                        "two_step.turned_on"
                    },
                    serde_json::json!({
                        "atSignIn": false,
                        "sessionsEnded": ended,
                        "trustedBrowsersForgotten": forgotten,
                    }),
                    now,
                )?;
            }
            tx.commit()?;
            Ok(out)
        })
        .await?;
    match outcome {
        SetUpOutcome::Confirmed(codes) => {
            code_accepted(&state, &attempt, now);
            state.deferred_mailboxes().forget_user(user.id, None);
            Ok(Json(AccountConfirmSetupResponse {
                recovery_codes: codes.map(|c| c.iter().map(|s| s.to_string()).collect()),
            }))
        }
        SetUpOutcome::Wrong => {
            code_refused(&state, attempt, &user, &ip_text, now).await?;
            Err(AppError::invalid_code())
        }
        SetUpOutcome::NotStarted => {
            code_not_checked(&state, &attempt, now);
            Err(AppError::wrong_step())
        }
    }
}

/// Make new recovery codes. The old ones stop working. With an authenticator app
/// it needs a code typed within the last 5 minutes (`403 confirm_code_required`).
#[utoipa::path(
    post,
    path = "/account/two-step/recovery-codes",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = EmptyRequest,
    responses(
        (status = 200, description = "Ten new codes (shown only here)", body = RecoveryCodesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, `confirm_required` or `confirm_code_required`", body = ApiError),
        (status = 409, description = "`wrong_step`: two-step verification is off", body = ApiError),
    )
)]
pub async fn new_recovery_codes(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(_empty): ApiJson<EmptyRequest>,
) -> ApiResult<Json<RecoveryCodesResponse>> {
    let now = state.clock().now();
    require_code_proof(&state, &current, now).await?;
    let st = state.clone();
    let user = current.session.user;
    let ip_text = ip.to_string();
    let codes = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !store::two_step_on(&tx, user.id)? {
                return Ok(None);
            }
            let codes = ts::replace_recovery_codes(&tx, st.keys(), &user, now)?;
            audit_self(
                &tx,
                &user,
                &ip_text,
                "two_step.recovery_codes_replaced",
                serde_json::json!({ "atSignIn": false }),
                now,
            )?;
            tx.commit()?;
            Ok(Some(codes))
        })
        .await?;
    let codes = codes.ok_or_else(AppError::wrong_step)?;
    Ok(Json(RecoveryCodesResponse {
        codes: codes.iter().map(|c| c.to_string()).collect(),
    }))
}

/// Turning two-step verification off.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnOffRequest {
    /// Also remove the person's passkeys that sign in (default `false`: they
    /// stay, and a passkey sign-in still counts as both steps). Second-step-only
    /// keys are always removed with two-step verification.
    #[serde(default)]
    pub also_remove_passkeys: bool,
}

/// Turn two-step verification off.
///
/// Deletes the app's secret, the recovery codes and every trusted browser, and
/// clears the stored "on" fact. Second-step-only keys are removed (marked,
/// kept) and the sessions where one of them was a step end; passkeys that sign
/// in stay unless `alsoRemovePasskeys` (passkeys.html, D32). No other session
/// ends. Refused when the policy requires it for this person. With an
/// authenticator app it needs a code typed within the last 5 minutes (`403
/// confirm_code_required`).
#[utoipa::path(
    post,
    path = "/account/two-step/disable",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = TurnOffRequest,
    responses(
        (status = 204, description = "Off"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, `confirm_required`, `confirm_code_required`, `two_step_required` (the policy requires it), or `forbidden`: `alsoRemovePasskeys` from the recovery sign-in", body = ApiError),
        (status = 409, description = "`wrong_step`: it is already off", body = ApiError),
    )
)]
pub async fn disable(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<TurnOffRequest>,
) -> ApiResult<StatusCode> {
    // The recovery sign-in cannot remove passkeys that sign in
    // (passkeysweb-sec-recheck B). Turning two-step off itself stays as it was.
    if body.also_remove_passkeys && current.session.kind == SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "The recovery sign-in cannot remove passkeys. Sign in normally to do this.",
        ));
    }
    let now = state.clock().now();
    require_code_proof(&state, &current, now).await?;
    let user = current.session.user;
    let ip_text = ip.to_string();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let (policy, settings) = policy_and_settings(&tx)?;
            let first = usual_first_step(&tx, user.id)?;
            if ts::required_by_policy(policy, &settings, user.role, first).is_some() {
                return Ok(Err(AppError::new(
                    StatusCode::FORBIDDEN,
                    ErrorCode::TwoStepRequired,
                    "Two-step verification is required for you on this server.",
                )));
            }
            let forgotten = store::delete_user_trusted_browsers(&tx, user.id)?;
            if !store::delete_two_step(&tx, user.id)? {
                return Ok(Err(AppError::wrong_step()));
            }
            // D32: second-step-only keys go with it (they would be useless);
            // sign-in keys stay unless asked. Sessions where a removed key was
            // a step end (D15); no other session ends.
            let removed = store::passkeys::mark_all_removed(
                &tx,
                user.id,
                !body.also_remove_passkeys,
                &user.email,
                "two_step_turned_off",
                now,
            )?;
            let ended = store::passkeys::end_sessions_of(&tx, &removed)?;
            audit_self(
                &tx,
                &user,
                &ip_text,
                "two_step.turned_off",
                serde_json::json!({
                    "trustedBrowsersForgotten": forgotten,
                    "passkeysRemoved": removed.len(),
                    "sessionsEnded": ended,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await??;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Trusted browsers and sessions
// ---------------------------------------------------------------------------

/// Forget one trusted browser: it asks for a code again.
#[utoipa::path(
    delete,
    path = "/account/trusted-browsers/{browserId}",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("browserId" = String, Path, description = "From `GET /account/security`")),
    responses(
        (status = 204, description = "Forgotten"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: none of yours has this id", body = ApiError),
    )
)]
pub async fn forget_trusted_browser(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(browser_id): Path<String>,
) -> ApiResult<StatusCode> {
    let now = state.clock().now();
    let user = current.session.user;
    let ip_text = ip.to_string();
    let found = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let found = store::delete_trusted_browser(&tx, user.id, &browser_id)?;
            if found {
                audit_self(
                    &tx,
                    &user,
                    &ip_text,
                    "two_step.trusted_browser_forgotten",
                    serde_json::json!({ "count": 1 }),
                    now,
                )?;
            }
            tx.commit()?;
            Ok(found)
        })
        .await?;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found("trusted browser"))
    }
}

/// How many were forgotten.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgottenResponse {
    /// Trusted browsers forgotten.
    pub forgotten: usize,
}

/// Forget every trusted browser of the person.
#[utoipa::path(
    delete,
    path = "/account/trusted-browsers",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Forgotten", body = ForgottenResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
    )
)]
pub async fn forget_trusted_browsers(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Json<ForgottenResponse>> {
    let now = state.clock().now();
    let user = current.session.user;
    let ip_text = ip.to_string();
    let forgotten = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let n = store::delete_user_trusted_browsers(&tx, user.id)?;
            audit_self(
                &tx,
                &user,
                &ip_text,
                "two_step.trusted_browser_forgotten",
                serde_json::json!({ "count": n }),
                now,
            )?;
            tx.commit()?;
            Ok(n)
        })
        .await?;
    Ok(Json(ForgottenResponse { forgotten }))
}

/// Sign out one of the person's other sessions.
#[utoipa::path(
    delete,
    path = "/account/sessions/{sessionId}",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("sessionId" = String, Path, description = "From `GET /account/security`")),
    responses(
        (status = 204, description = "Signed out"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: none of yours has this id", body = ApiError),
        (status = 409, description = "`conflict`: this is the current session (use `POST /auth/logout`)", body = ApiError),
    )
)]
pub async fn sign_out_session(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(session_id): Path<String>,
) -> ApiResult<StatusCode> {
    let now = state.clock().now();
    let user = current.session.user;
    let keep = current.token_hash;
    let ip_text = ip.to_string();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let out = store::delete_user_session_by_id(&tx, user.id, &session_id, &keep)?;
            if out == Some(true) {
                audit_self(
                    &tx,
                    &user,
                    &ip_text,
                    "account.session_signed_out",
                    serde_json::json!({ "count": 1 }),
                    now,
                )?;
            }
            tx.commit()?;
            Ok(out)
        })
        .await?;
    match outcome {
        Some(true) => Ok(StatusCode::NO_CONTENT),
        Some(false) => Err(conflict(
            "This is the session you are using. Sign out instead.",
        )),
        None => Err(not_found("session")),
    }
}

/// How many sessions were signed out.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignedOutResponse {
    /// Sessions signed out.
    pub signed_out: usize,
}

/// Sign out every other session of the person (and end their pending
/// sign-ins).
#[utoipa::path(
    delete,
    path = "/account/sessions",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Signed out", body = SignedOutResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
    )
)]
pub async fn sign_out_other_sessions(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let user = current.session.user;
    let uid = user.id;
    let keep = current.token_hash;
    let ip_text = ip.to_string();
    let signed_out = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let n = store::delete_other_user_sessions(&tx, user.id, &keep)?;
            audit_self(
                &tx,
                &user,
                &ip_text,
                "account.session_signed_out",
                serde_json::json!({ "count": n, "allOthers": true }),
                now,
            )?;
            tx.commit()?;
            Ok(n)
        })
        .await?;
    // The person's pending sign-ins ended: so do the mailboxes waiting for them.
    state.deferred_mailboxes().forget_user(uid, None);
    // Sign Out Everywhere holds their scheduled messages for a check
    // (Send Later M5).
    crate::later::hold_for_check(&state, uid).await;
    Ok(Json(SignedOutResponse { signed_out }).into_response())
}
