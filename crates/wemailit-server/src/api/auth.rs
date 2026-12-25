//! Sign-in, sessions and the administrator recovery sign-in.
//!
//! # Sessions
//!
//! - Token: 256 random bits, base64url, in an `HttpOnly` cookie
//!   (`__Host-wemailit_session`; `wemailit_session` with
//!   `WEMAILIT_INSECURE_DEV_COOKIES`), `SameSite=Lax; Path=/`, `Secure` unless that
//!   development flag is set. The database stores only SHA-256 of the token.
//! - Lifetimes: standard sessions expire after [`STANDARD_IDLE`] without activity
//!   and at most [`STANDARD_ABSOLUTE`] after sign-in; recovery sessions after
//!   [`RECOVERY_IDLE`] / [`RECOVERY_ABSOLUTE`]. Activity is recorded at most once a
//!   minute.
//! - Every sign-in issues a new token and deletes the session the request came with
//!   (no fixation). Signing out deletes the session; changing the password deletes
//!   every session and pending sign-in of that user, forgets their trusted
//!   browsers, and issues a new session for the caller that keeps this one's
//!   method and second step (the person proved the current password just now).
//! - A session records how its sign-in was done: the first step (`method`) and,
//!   separately, the second step (`second_step`: `none`, `code`, `recovery_code`,
//!   `trusted_browser`). When two-step verification asks for a second step, the
//!   password answer is a pending sign-in instead (`202`; see
//!   [`super::two_step`]), which is not a session.
//! - At most [`store::MAX_SESSIONS_PER_USER`] sessions per user; older ones are
//!   removed.
//!
//! # Uniform failures
//!
//! Unknown address, wrong password, disabled account, account without a password,
//! and (for recovery) a non-administrator all produce the same `401
//! invalid_credentials` after a full Argon2 verification (against a dummy hash when
//! there is no account), and count against the same throttles.
//!
//! Mailbox Login (`method: mailbox_login`) is in [`super::mailbox_login`]; it uses
//! the same throttles and the same uniform answer.
//!
//! # Throttling (see [`crate::throttle`] for the numbers)
//!
//! In order, before the password is checked:
//!
//! 1. attempts per client address (and, for IPv6, per /48);
//! 2. failures per client address (normal sign-in only);
//! 3. the lock for this (account, client address) pair, which starts after repeated
//!    failures from that address. The account itself is never locked: the real
//!    person on another address is still let in;
//! 4. if this address has not signed in to this account before: the account's slow
//!    verification budget and the server-wide ceiling on anonymous password checks;
//! 5. a permit in the sign-in (or recovery) hashing lane, with a bounded queue.
//!
//! All refusals are `429 rate_limited` with `Retry-After`, the same for unknown and
//! existing accounts. Changing the password (`POST /auth/password`) is limited only
//! per signed-in user and uses its own hashing lane, so anonymous failures cannot
//! block it.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{header, request::Parts, HeaderMap, StatusCode},
    response::{AppendHeaders, IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{
    clear_cookie, cookie, csrf_header, set_cookie, ApiJson, ClientIp, CookieSpec,
};
use super::two_step::PendingSignInResponse;
use crate::crypto::{hash_token, Keyring, Token};
use crate::net::throttle_key;
use crate::password::{self, check_policy, Lane};
use crate::settings::{normalize_email, Errors, SecretString, SsoProviderType};
use crate::store::{self, NewAudit, NewSession, Role, SecondStep, Session, SessionKind, User};
use crate::throttle::Scope;
use crate::AppState;

/// Idle timeout of a standard session: 12 hours.
pub const STANDARD_IDLE: i64 = 12 * 3600;
/// Absolute lifetime of a standard session: 7 days.
pub const STANDARD_ABSOLUTE: i64 = 7 * 24 * 3600;
/// The same for single sign-on through a provider whose groups decide who gets in:
/// providers do not say when a group changes, so its members sign in again sooner.
pub const GROUPS_ABSOLUTE: i64 = 24 * 3600;
/// Idle timeout of a recovery session: 15 minutes.
pub const RECOVERY_IDLE: i64 = 15 * 60;
/// Absolute lifetime of a recovery session: 1 hour.
pub const RECOVERY_ABSOLUTE: i64 = 3600;

const CSRF_PURPOSE: &[u8] = b"session";

/// The session cookie's attributes.
pub fn session_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_session"
        } else {
            "wemailit_session"
        },
        same_site: "Lax",
        secure: state.secure_cookies(),
    }
}

/// The authenticated session of the current request, inserted by the route guard.
#[derive(Debug, Clone)]
pub struct CurrentSession {
    /// The session and its user.
    pub session: Session,
    /// Hash of the session token.
    pub token_hash: [u8; 32],
    /// The CSRF token for this session.
    pub csrf_token: String,
}

impl FromRequestParts<AppState> for CurrentSession {
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut Parts,
        _: &AppState,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(
            // Absent only if a handler using this extractor was registered as public:
            // fail closed.
            parts
                .extensions
                .get::<Self>()
                .cloned()
                .ok_or_else(AppError::unauthenticated),
        )
    }
}

/// Checks the session cookie (and the CSRF token on unsafe methods) and, for
/// `admin`, the role. On success inserts [`CurrentSession`] into the request.
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize(
    state: &AppState,
    req: &mut Request,
    admin: bool,
) -> Result<(), Box<Response>> {
    authorize_session(state, req, admin, false).await
}

/// [`authorize`]; a `passive` request (the mail window's status poll, or a
/// mail read it makes by itself and marks with `X-Passive-Request`; see
/// `RouteInfo`) does not refresh the session's `last_seen_at`,
/// so it neither keeps the session from idling out nor counts as the person
/// being active.
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize_session(
    state: &AppState,
    req: &mut Request,
    admin: bool,
    passive: bool,
) -> Result<(), Box<Response>> {
    let spec = session_cookie(state);
    let Some(token) = cookie(req.headers(), spec.name).map(Zeroizing::new) else {
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    let hash = hash_token(&token);
    let now = state.clock().now();
    let session = state
        .db()
        .call(move |c| {
            if passive {
                store::live_session_passive(c, &hash, now)
            } else {
                store::live_session(c, &hash, now)
            }
        })
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    let Some(session) = session else {
        let mut res = AppError::unauthenticated().into_response();
        res.headers_mut()
            .append(header::SET_COOKIE, clear_cookie(spec));
        return Err(Box::new(res));
    };
    if super::is_unsafe(req.method()) {
        let ok = csrf_header(req.headers())
            .is_some_and(|t| state.keys().verify_csrf(CSRF_PURPOSE, &token, t));
        if !ok {
            return Err(Box::new(AppError::csrf().into_response()));
        }
    }
    if admin && session.user.role != Role::Administrator {
        return Err(Box::new(
            AppError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "Only administrators can do this.",
            )
            .into_response(),
        ));
    }
    let csrf_token = state.keys().csrf_token(CSRF_PURPOSE, &token);
    req.extensions_mut().insert(CurrentSession {
        session,
        token_hash: hash,
        csrf_token,
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

/// The signed-in person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserView {
    /// Stable user id.
    pub id: String,
    /// Full name.
    pub name: String,
    /// Email address (lowercase).
    pub email: String,
    /// Role.
    pub role: Role,
    /// Two-step verification is on for this person.
    pub two_step_enabled: bool,
}

impl From<&User> for UserView {
    fn from(u: &User) -> Self {
        Self {
            id: u.public_id.clone(),
            name: u.name.clone(),
            email: u.email.clone(),
            role: u.role,
            two_step_enabled: u.two_step_enabled,
        }
    }
}

/// How the first step of a sign-in was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionMethod {
    /// WeMailIt password.
    LocalAccounts,
    /// Mailbox password.
    MailboxLogin,
    /// Single sign-on.
    SingleSignOn,
    /// The administrator recovery sign-in (WeMailIt password).
    Recovery,
}

impl SessionMethod {
    /// From a stored session method.
    pub fn of(method: &str) -> Self {
        match method {
            store::SESSION_METHOD_LOCAL => Self::LocalAccounts,
            store::SESSION_METHOD_MAILBOX => Self::MailboxLogin,
            store::SESSION_METHOD_RECOVERY => Self::Recovery,
            _ => Self::SingleSignOn,
        }
    }
}

/// Session timing and how it was signed in.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    /// `standard`, or `recovery` for the administrator recovery sign-in.
    pub kind: SessionKind,
    /// Absolute expiry (Unix seconds).
    pub expires_at: i64,
    /// Expiry if there is no further activity (Unix seconds).
    pub idle_expires_at: i64,
    /// How the first step of the sign-in was done.
    pub method: SessionMethod,
    /// The second step of the sign-in.
    pub second_step: SecondStep,
}

impl From<&Session> for SessionInfo {
    fn from(s: &Session) -> Self {
        Self {
            kind: s.kind,
            expires_at: s.expires_at,
            idle_expires_at: s.idle_expires_at(),
            method: SessionMethod::of(&s.method),
            second_step: s.second_step,
        }
    }
}

/// Returned by every endpoint that signs someone in, and by `GET /auth/session`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    /// Who is signed in.
    pub user: UserView,
    /// Session timing.
    pub session: SessionInfo,
    /// Send this in the `X-CSRF-Token` header on POST, PUT and DELETE requests. Keep
    /// it in memory only; fetch it again with `GET /auth/session` after a reload.
    pub csrf_token: String,
}

fn session_response(keys: &Keyring, session: &Session, token: &str) -> SessionResponse {
    SessionResponse {
        user: UserView::from(&session.user),
        session: SessionInfo::from(session),
        csrf_token: keys.csrf_token(CSRF_PURPOSE, token),
    }
}

/// How a new session was signed in (see [`start_session`]).
#[derive(Debug, Clone)]
pub struct SessionStart<'a> {
    /// Kind.
    pub kind: SessionKind,
    /// Sign-in method (replaced by [`store::SESSION_METHOD_RECOVERY`] for
    /// recovery sessions).
    pub method: &'a str,
    /// The second step of the sign-in.
    pub second_step: SecondStep,
    /// Client address.
    pub client_ip: Option<String>,
    /// Browser label.
    pub label: &'a str,
    /// For Mailbox Login: the IMAP server that checked the password.
    pub verified_endpoint: Option<&'a str>,
    /// A session to delete (the one the request came with: no fixation).
    pub replaces: Option<[u8; 32]>,
    /// The first step when it is not what the method stands for: `passkey`
    /// for a passkey sign-in (see [`store::passkeys::first_step`]). `None`:
    /// from the method.
    pub first_step: Option<&'a str>,
    /// The key that was the first or the second step.
    pub passkey_id: Option<i64>,
    /// How far the new session is already "Confirm It Is You".
    pub proof: SessionProof,
}

/// What a new session's "Confirm It Is You" starts from.
#[derive(Debug, Clone, Copy)]
pub enum SessionProof {
    /// A sign-in, which counts as [`crate::two_step::sign_in_confirms_until`]
    /// says; for single sign-on, when the provider says the person signed in there.
    SignIn {
        /// See [`crate::two_step::sign_in_confirms_until`].
        provider_auth_at: Option<i64>,
    },
    /// The session replaces another one of the person and keeps its proof.
    Keep(i64),
}

/// Creates a session for `user` (synchronously, inside a database transaction) and
/// deletes `start.replaces` if given. Returns the token and the response body.
///
/// # Errors
///
/// Database or random number generator failures.
pub fn start_session(
    conn: &wemailit_sql::Conn,
    keys: &Keyring,
    user: &User,
    start: &SessionStart<'_>,
    now: i64,
) -> anyhow::Result<(Zeroizing<String>, SessionResponse)> {
    if let Some(old) = start.replaces {
        store::delete_session(conn, &old)?;
    }
    let kind = start.kind;
    let (idle, absolute) = match kind {
        SessionKind::Standard => (STANDARD_IDLE, STANDARD_ABSOLUTE),
        SessionKind::Recovery => (RECOVERY_IDLE, RECOVERY_ABSOLUTE),
    };
    let method = if kind == SessionKind::Recovery {
        store::SESSION_METHOD_RECOVERY
    } else {
        start.method
    };
    let absolute = if kind == SessionKind::Standard && store::groups_decide(conn, method)? {
        GROUPS_ABSOLUTE
    } else {
        absolute
    };
    let first_step = start
        .first_step
        .unwrap_or_else(|| store::passkeys::first_step::of_method(method));
    let confirmed_until = match start.proof {
        SessionProof::Keep(until) => until,
        SessionProof::SignIn { provider_auth_at } => {
            // As stored now: the sign-in may just have turned two-step
            // verification on in this transaction.
            crate::two_step::sign_in_confirms_until(
                crate::two_step::FirstStep::of_method(method),
                start.second_step,
                store::two_step_on(conn, user.id)?,
                store::password_facts(conn, user.id)?.0.is_some(),
                provider_auth_at,
                now,
            )
        }
    };
    let token = Token::generate()?;
    let public_id = super::admin::new_public_id()?;
    store::insert_session(
        conn,
        &NewSession {
            token_hash: &token.hash,
            public_id: &public_id,
            user_id: user.id,
            kind,
            idle_timeout: idle,
            expires_at: now + absolute,
            client_ip: start.client_ip.clone(),
            method,
            second_step: start.second_step,
            label: start.label,
            confirmed_until,
            verified_endpoint: start.verified_endpoint,
            first_step,
            passkey_id: start.passkey_id,
        },
        now,
    )?;
    // Read back the user: whether two-step verification is on may have changed
    // in this transaction.
    let user = store::user_by_id(conn, user.id)?.unwrap_or_else(|| user.clone());
    let session = Session {
        user,
        kind,
        last_seen_at: now,
        idle_timeout: idle,
        expires_at: now + absolute,
        method: method.to_owned(),
        second_step: start.second_step,
        public_id,
        confirmed_until,
        code_confirmed_until: 0,
        first_step: first_step.to_owned(),
        passkey_id: start.passkey_id,
    };
    let body = session_response(keys, &session, &token.value);
    Ok((token.value, body))
}

/// The browser label of a request (see [`crate::two_step::browser_label`]).
pub fn label_of(headers: &HeaderMap) -> String {
    crate::two_step::browser_label(
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    )
}

/// A response that sets the session cookie.
pub fn signed_in_response(
    state: &AppState,
    token: &str,
    body: SessionResponse,
    extra_cookie: Option<axum::http::HeaderValue>,
) -> Response {
    let max_age = body.session.expires_at - state.clock().now();
    let mut cookies = vec![(
        header::SET_COOKIE,
        set_cookie(session_cookie(state), token, max_age),
    )];
    if let Some(c) = extra_cookie {
        cookies.push((header::SET_COOKIE, c));
    }
    (AppendHeaders(cookies), Json(body)).into_response()
}

// ---------------------------------------------------------------------------
// GET /auth/methods
// ---------------------------------------------------------------------------

/// Self-registration status.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelfRegistrationMethod {
    /// Turned on by the administrator.
    pub enabled: bool,
    /// Actually usable in this version. Always `false` for now.
    pub available: bool,
}

/// Local Accounts on the sign-in page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocalAccountsMethod {
    /// Turned on by the administrator.
    pub enabled: bool,
    /// Usable now (`enabled` and implemented).
    pub available: bool,
    /// Self-registration.
    pub self_registration: SelfRegistrationMethod,
}

/// Mailbox Login on the sign-in page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxLoginMethod {
    /// Turned on by the administrator.
    pub enabled: bool,
    /// Usable now: `enabled`, and the server that checks mailbox passwords (the Mail
    /// Server, or the custom IMAP server) is configured.
    pub available: bool,
    /// Domains whose addresses use Mailbox Login (empty: all). Lets the sign-in page
    /// pick "Mail Account" or "WeMailIt Account" from the typed address.
    pub allowed_domains: Vec<String>,
}

/// One "Sign In With …" button.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoButton {
    /// Provider slug (as in its redirect URL).
    pub slug: String,
    /// Button label: "Sign In With {buttonName}".
    pub button_name: String,
    /// Preset, for an icon.
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// Usable now: a client secret is stored and the server knows its public URL
    /// (`WEMAILIT_PUBLIC_URL`), from which the redirect URL is made. Start with a
    /// browser navigation to `/auth/oidc/{slug}/start`.
    pub available: bool,
}

/// Single Sign-On on the sign-in page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SingleSignOnMethod {
    /// Turned on by the administrator.
    pub enabled: bool,
    /// Buttons, in order. Empty when SSO is off.
    pub providers: Vec<SsoButton>,
}

/// Which sign-in methods the sign-in page should offer. Public; contains nothing
/// sensitive (no issuers, client ids or secrets).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethodsResponse {
    /// The server has not been set up; show setup instead of sign-in.
    pub setup_required: bool,
    /// Local Accounts.
    pub local_accounts: LocalAccountsMethod,
    /// Mailbox Login.
    pub mailbox_login: MailboxLoginMethod,
    /// Single Sign-On.
    pub single_sign_on: SingleSignOnMethod,
}

/// Sign-in methods offered on the sign-in page.
///
/// `enabled` reflects the administrator's choice; `available` says whether the
/// method works in this version. The administrator recovery sign-in is deliberately
/// not listed.
#[utoipa::path(
    get,
    path = "/auth/methods",
    tag = "auth",
    responses((status = 200, description = "Sign-in methods", body = AuthMethodsResponse))
)]
pub async fn methods(State(state): State<AppState>) -> ApiResult<Json<AuthMethodsResponse>> {
    let (completed, stored, providers, server) = state
        .db()
        .call(|c| {
            Ok((
                store::setup_completed(c)?,
                store::sign_in(c)?,
                store::providers(c)?
                    .into_iter()
                    .map(|p| {
                        let secret =
                            store::secret_exists(c, &store::sso_secret_name(&p.public_id))?;
                        Ok((p, secret))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?,
                store::mail_server(c)?,
            ))
        })
        .await?;
    let res = match stored.filter(|_| completed) {
        None => AuthMethodsResponse {
            setup_required: !completed,
            local_accounts: LocalAccountsMethod {
                enabled: false,
                available: false,
                self_registration: SelfRegistrationMethod {
                    enabled: false,
                    available: false,
                },
            },
            mailbox_login: MailboxLoginMethod {
                enabled: false,
                available: false,
                allowed_domains: Vec::new(),
            },
            single_sign_on: SingleSignOnMethod {
                enabled: false,
                providers: Vec::new(),
            },
        },
        Some(s) => AuthMethodsResponse {
            setup_required: false,
            local_accounts: LocalAccountsMethod {
                enabled: s.local.enabled,
                available: s.local.enabled,
                self_registration: SelfRegistrationMethod {
                    enabled: s.local.enabled && s.local.self_registration,
                    available: false,
                },
            },
            mailbox_login: MailboxLoginMethod {
                enabled: s.mailbox.enabled,
                // Usable when on and the server that checks passwords is configured.
                available: s.mailbox.enabled
                    && crate::mail::mailbox_imap(server.as_ref(), &s.mailbox).is_some(),
                allowed_domains: if s.mailbox.enabled {
                    s.mailbox.allowed_domains.clone()
                } else {
                    Vec::new()
                },
            },
            single_sign_on: SingleSignOnMethod {
                enabled: s.sso_enabled,
                providers: if s.sso_enabled {
                    providers
                        .into_iter()
                        .map(|(p, secret)| SsoButton {
                            slug: p.slug,
                            button_name: p.button_name,
                            provider_type: p.provider_type,
                            // The redirect URL comes from WEMAILIT_PUBLIC_URL only.
                            available: secret && state.public_origin().is_some(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
            },
        },
    };
    Ok(Json(res))
}

// ---------------------------------------------------------------------------
// POST /auth/login and /auth/recovery
// ---------------------------------------------------------------------------

/// Which password a sign-in checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    /// The WeMailIt password (Local Accounts). The default.
    #[default]
    LocalAccounts,
    /// The mailbox password, checked by the administrator's mail server (Mailbox
    /// Login).
    MailboxLogin,
}

/// Email address, password and which password it is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginRequest {
    /// Email address.
    #[schema(example = "dana@example.com")]
    pub email: String,
    /// Password. Write-only.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
    /// `local_accounts` (default) checks the WeMailIt password; `mailbox_login`
    /// checks the mailbox password with the mail server. The server never tries the
    /// other one: the client chooses.
    #[serde(default)]
    pub method: LoginMethod,
}

/// Email address and password of an administrator (recovery sign-in).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryRequest {
    /// Email address.
    #[schema(example = "dana@example.com")]
    pub email: String,
    /// Password. Write-only.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

/// Which sign-in throttles apply: the normal ones (WeMailIt password and Mailbox
/// Login share them) or the stricter recovery ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Standard,
    Recovery,
}

/// Sign in with a WeMailIt password (Local Accounts) or a mailbox password
/// (Mailbox Login), as chosen by `method`.
///
/// Sets the session cookie and returns the session. Any previous session cookie on
/// this browser is invalidated.
///
/// Mailbox Login checks the password by logging in to the IMAP server the
/// administrator configured, never one derived from the address. Addresses outside
/// the allowed domains are refused without contacting it. Every failure (unknown
/// mailbox, wrong password, mail server unreachable, disallowed domain, an
/// administrator or disabled account) is the same `401 invalid_credentials`. On the
/// first success a person (role `user`) is created; with "add the mailbox
/// automatically" the mailbox is added to their mail and its password stored
/// encrypted (only once the second step, if one is asked, is done).
///
/// When two-step verification asks for a second step (the person has it on, or
/// must set it up now), the answer is `202` with a pending sign-in instead of a
/// session: continue with the `/auth/two-step` routes. A pending sign-in opens
/// nothing else. A trusted browser (`__Host-wemailit_trusted` cookie) of this
/// person skips the code while the administrator allows it.
#[utoipa::path(
    post,
    path = "/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionResponse,
         headers(("Set-Cookie" = String, description = "Session cookie"))),
        (status = 202, description = "Password accepted; a second step is needed. Pending sign-in cookie set, session cookie cleared", body = PendingSignInResponse,
         headers(("Set-Cookie" = String, description = "Pending sign-in cookie"))),
        (status = 401, description = "`invalid_credentials`", body = ApiError),
        (status = 403, description = "`method_disabled` (the chosen method is off) or `csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_required`", body = ApiError),
        (status = 429, description = "`rate_limited`: too many attempts from this address or for this account, too many password checks on the server, or the server is busy (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(body): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    match body.method {
        LoginMethod::LocalAccounts => {
            sign_in(
                &state,
                ip,
                &headers,
                body.email,
                body.password,
                Mode::Standard,
            )
            .await
        }
        LoginMethod::MailboxLogin => {
            super::mailbox_login::sign_in(&state, ip, &headers, body.email, body.password).await
        }
    }
}

/// Administrator recovery sign-in.
///
/// Works even when Local Accounts is off, for administrators only, and is not listed
/// by `/auth/methods`. Throttled more strictly than normal sign-in. The session is a
/// short `recovery` session. Every attempt is recorded in the audit log.
///
/// With two-step verification on (or required), the second step is always asked:
/// `202` with a pending sign-in. Trusted browsers are never honoured or offered
/// here.
#[utoipa::path(
    post,
    path = "/auth/recovery",
    tag = "auth",
    request_body = RecoveryRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionResponse,
         headers(("Set-Cookie" = String, description = "Session cookie"))),
        (status = 202, description = "Password accepted; a second step is needed. Pending sign-in cookie set, session cookie cleared", body = PendingSignInResponse,
         headers(("Set-Cookie" = String, description = "Pending sign-in cookie"))),
        (status = 401, description = "`invalid_credentials`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_required`", body = ApiError),
        (status = 429, description = "`rate_limited`: too many attempts from this address or for this account, or the server is busy (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn recovery(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(body): ApiJson<RecoveryRequest>,
) -> ApiResult<Response> {
    sign_in(
        &state,
        ip,
        &headers,
        body.email,
        body.password,
        Mode::Recovery,
    )
    .await
}

pub(super) fn throttled(r: Result<(), crate::throttle::RetryAfter>) -> ApiResult<()> {
    r.map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))
}

/// The throttling key for an email address as typed: normalised when valid,
/// otherwise trimmed, lowercased and truncated, so unknown and malformed addresses
/// are throttled exactly like real ones. A `+detail` in the local part is
/// dropped (`ada+x@example.org` counts as `ada@example.org`): most mail servers
/// deliver such aliases to the same mailbox, so they must share its budget.
pub(super) fn account_key(email: &str) -> String {
    let key = normalize_email(email)
        .unwrap_or_else(|| email.trim().to_lowercase().chars().take(320).collect());
    match key.rsplit_once('@') {
        Some((local, domain)) => match local.split_once('+') {
            Some((base, _)) if !base.is_empty() => format!("{base}@{domain}"),
            _ => key,
        },
        None => key,
    }
}

/// Longest `details.target` in the audit log.
pub const AUDIT_TARGET_MAX: usize = 100;

/// What an anonymous request named, safe to store and show: control characters
/// replaced by `?`, at most [`AUDIT_TARGET_MAX`] characters.
pub fn audit_target(typed: &str) -> String {
    typed
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(AUDIT_TARGET_MAX)
        .collect()
}

/// The throttle scopes and numbers of one sign-in mode.
pub(super) struct ModeRules {
    pub(super) pair_scope: Scope,
    pair: crate::throttle::BackoffPolicy,
    pub(super) budget_scope: Scope,
    budget: crate::throttle::BucketPolicy,
    lane: Lane,
    pub(super) method: &'static str,
}

pub(super) fn rules(state: &AppState, mode: Mode) -> ModeRules {
    let p = state.throttle().policies;
    match mode {
        Mode::Standard => ModeRules {
            pair_scope: Scope::LoginPair,
            pair: p.login_pair,
            budget_scope: Scope::LoginAccountBudget,
            budget: p.login_account_budget,
            lane: Lane::Login,
            method: "password",
        },
        Mode::Recovery => ModeRules {
            pair_scope: Scope::RecoveryPair,
            pair: p.recovery_pair,
            budget_scope: Scope::RecoveryAccountBudget,
            budget: p.recovery_account_budget,
            lane: Lane::Recovery,
            method: "recovery",
        },
    }
}

/// The per-request throttling state of one sign-in attempt.
pub(super) struct Attempt {
    ip: std::net::IpAddr,
    pub(super) ip_text: String,
    pub(super) account: String,
    /// `account` and the client address's throttle key.
    pub(super) pair: String,
    /// The pair signed in successfully before: budget and ceiling do not apply.
    known: bool,
    /// A budget token was taken (and is given back on success).
    pub(super) took_token: bool,
    /// The failure counted in advance against the client address (standard
    /// sign-in only); given back on success or when the password was not checked.
    ip_failure: Option<crate::throttle::ReservedEvent>,
    /// The failure counted in advance against the (account, address) pair.
    pair_failure: Option<crate::throttle::ReservedFailure>,
}

/// Gives back everything an attempt counted in advance (budget token, address
/// and pair failures): for an attempt whose password was never checked. Without
/// this call every reservation stands, so an attempt that is cut short (the
/// client went away, an internal error) still counts.
pub(super) fn release(
    state: &AppState,
    mode: Mode,
    r: &ModeRules,
    attempt: &mut Attempt,
    now: i64,
) {
    let throttle = state.throttle();
    if attempt.took_token {
        throttle.refund(r.budget_scope, &attempt.account, now);
        attempt.took_token = false;
    }
    if let Some(reserved) = attempt.ip_failure.take() {
        if mode == Mode::Standard {
            let limit = throttle.policies.login_ip_failures;
            throttle.release_ip(Scope::LoginIpFailures, attempt.ip, limit, reserved, now);
        }
    }
    if let Some(reserved) = attempt.pair_failure.take() {
        throttle.release_failure(r.pair_scope, &attempt.pair, reserved, r.pair, now);
    }
}

/// A successful sign-in: clears the pair's failures, remembers the pair, gives
/// back the budget token and the address failure counted in advance.
pub(super) fn succeeded(
    state: &AppState,
    mode: Mode,
    r: &ModeRules,
    attempt: &mut Attempt,
    now: i64,
) {
    let throttle = state.throttle();
    throttle.success(r.pair_scope, &attempt.pair, now);
    throttle.mark_known(&attempt.pair, now);
    attempt.pair_failure = None;
    release(state, mode, r, attempt, now);
}

async fn sign_in(
    state: &AppState,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    email: String,
    password: SecretString,
    mode: Mode,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let (completed, stored) = state
        .db()
        .call(|c| Ok((store::setup_completed(c)?, store::sign_in(c)?)))
        .await?;
    if !completed {
        return Err(AppError::setup_required());
    }
    if mode == Mode::Standard && !stored.is_some_and(|s| s.local.enabled) {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::MethodDisabled,
            "Signing in with a WeMailIt password is turned off on this server.",
        ));
    }

    let r = rules(state, mode);
    let mut attempt = check_throttles(state, mode, &r, ip, &email, now).await?;

    let lookup = normalize_email(&email);
    let found = match lookup {
        Some(email) => {
            state
                .db()
                .call(move |c| store::user_with_password(c, &email))
                .await?
        }
        None => None,
    };
    let phc = found.as_ref().and_then(|(_, p)| p.clone());
    let verified = match state
        .hasher()
        .verify(password.to_zeroizing(), phc.clone(), r.lane)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            // Not checked: give back what was counted in advance.
            release(state, mode, &r, &mut attempt, now);
            return Err(e.into());
        }
    };
    let user = found.map(|(u, _)| u).filter(|u| {
        verified && !u.disabled && (mode == Mode::Standard || u.role == Role::Administrator)
    });

    let Some(user) = user else {
        record_failure(state, mode, &r, &mut attempt, now).await?;
        return Err(AppError::invalid_credentials());
    };

    succeeded(state, mode, &r, &mut attempt, now);

    // Upgrade the hash if the parameters changed since it was made.
    let rehash = match &phc {
        Some(h) if password::needs_rehash(h) => Some(
            state
                .hasher()
                .hash(password.to_zeroizing(), Lane::Authenticated)
                .await?,
        ),
        _ => None,
    };
    open_session(state, headers, mode, user, rehash, attempt.ip_text, now).await
}

/// Stores the session (and an upgraded hash) for a successful sign-in, or the
/// pending sign-in when a second step is needed, records it in the audit log and
/// builds the response.
async fn open_session(
    state: &AppState,
    headers: &HeaderMap,
    mode: Mode,
    user: store::User,
    rehash: Option<String>,
    ip_text: String,
    now: i64,
) -> ApiResult<Response> {
    let first = super::two_step::FirstStepDone::from_request(
        state,
        headers,
        match mode {
            Mode::Standard => SessionKind::Standard,
            Mode::Recovery => SessionKind::Recovery,
        },
        store::SESSION_METHOD_LOCAL,
        None,
        ip_text,
    );
    let st = state.clone();
    let uid = user.id;
    let opened = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // A stronger hash of the same password: not a password change
            // (D28 must not see one).
            if let Some(h) = &rehash {
                store::rehash_password(&tx, user.id, h)?;
            }
            let opened = super::two_step::open_after_first_step(
                &tx,
                st.keys(),
                &user,
                &first,
                serde_json::json!({ "method": "password" }),
                now,
            )?;
            tx.commit()?;
            Ok(opened)
        })
        .await?;
    if matches!(mode, Mode::Recovery) {
        // A recovery sign-in holds the person's scheduled messages for a
        // check (Send Later M5); the recovery code it uses also changes
        // their mark.
        crate::later::hold_for_check(state, uid).await;
    }
    Ok(super::two_step::opened_response(state, opened, Vec::new()))
}

/// Applies the throttles in the order given in the module docs and counts the
/// attempt. Every limit is checked and counted in one step under the throttle's
/// lock, at the start: the attempt is counted as a failure against the client
/// address and the (account, address) pair, and takes a budget token, **before**
/// the password is checked; [`succeeded`] or [`release`] give back what does
/// not apply. So concurrent attempts each see the ones still running. Refusals
/// by the account budget are recorded in the audit log.
pub(super) async fn check_throttles(
    state: &AppState,
    mode: Mode,
    r: &ModeRules,
    ip: std::net::IpAddr,
    typed_email: &str,
    now: i64,
) -> ApiResult<Attempt> {
    let throttle = state.throttle();
    let p = throttle.policies;
    let ip_failure = match mode {
        Mode::Standard => {
            throttled(throttle.hit_ip(Scope::LoginIpAttempts, ip, p.login_ip_attempts, now))?;
            Some(
                throttle
                    .reserve_ip(Scope::LoginIpFailures, ip, p.login_ip_failures, now)
                    .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))?,
            )
        }
        Mode::Recovery => {
            throttled(throttle.hit_ip(Scope::RecoveryIpAttempts, ip, p.recovery_ip_attempts, now))?;
            None
        }
    };
    let account = account_key(typed_email);
    let pair = format!("{account}\n{}", throttle_key(ip));
    let mut attempt = Attempt {
        ip,
        ip_text: ip.to_string(),
        account,
        pair,
        known: false,
        took_token: false,
        ip_failure,
        pair_failure: None,
    };
    match throttle.reserve_failure(r.pair_scope, &attempt.pair, r.pair, now) {
        Ok(reserved) => attempt.pair_failure = Some(reserved),
        Err(retry) => {
            release(state, mode, r, &mut attempt, now);
            return Err(AppError::rate_limited(retry.0));
        }
    }
    attempt.known = throttle.is_known(&attempt.pair, now);
    if !attempt.known {
        if let Err(retry) = throttle.take(r.budget_scope, &attempt.account, r.budget, now) {
            release(state, mode, r, &mut attempt, now);
            audit_anonymous(
                state,
                "auth.account_throttled",
                &attempt.account,
                &ip.to_string(),
                serde_json::json!({ "method": r.method, "retryAfterSeconds": retry.0 }),
                now,
            )
            .await?;
            return Err(AppError::rate_limited(retry.0));
        }
        attempt.took_token = true;
        if let Err(retry) = throttle.hit(
            Scope::UnauthenticatedVerifications,
            "*",
            p.unauthenticated_verifications,
            now,
        ) {
            release(state, mode, r, &mut attempt, now);
            return Err(AppError::rate_limited(retry.0));
        }
    }
    Ok(attempt)
}

/// Records an event caused by an anonymous request: fixed actor, the cleaned target
/// in `details.target`, repeats merged (see [`store::audit_coalesced`]).
pub(super) async fn audit_anonymous(
    state: &AppState,
    action: &'static str,
    typed_target: &str,
    ip_text: &str,
    mut details: serde_json::Value,
    now: i64,
) -> ApiResult<()> {
    let target = audit_target(typed_target);
    if let Some(obj) = details.as_object_mut() {
        obj.insert("target".to_owned(), target.clone().into());
    }
    let ip_text = ip_text.to_owned();
    state
        .db()
        .call(move |c| {
            store::audit_coalesced(
                c,
                &NewAudit {
                    actor_user_id: None,
                    actor: store::ANONYMOUS_ACTOR,
                    action,
                    client_ip: Some(&ip_text),
                    details,
                },
                &target,
                now,
            )
        })
        .await?;
    Ok(())
}

/// A failed sign-in: keeps the failures counted in advance against the client
/// address and the (account, address) pair (and the budget token), and records
/// recovery failures and new locks in the audit log.
pub(super) async fn record_failure(
    state: &AppState,
    mode: Mode,
    r: &ModeRules,
    attempt: &mut Attempt,
    now: i64,
) -> ApiResult<()> {
    attempt.ip_failure = None;
    attempt.took_token = false;
    let locked = attempt.pair_failure.take().and_then(|f| f.lock);
    if mode == Mode::Recovery {
        audit_anonymous(
            state,
            "auth.recovery_failed",
            &attempt.account,
            &attempt.ip_text,
            serde_json::json!({}),
            now,
        )
        .await?;
    }
    if let Some(secs) = locked {
        tracing::warn!(
            method = r.method,
            lock_seconds = secs,
            known_address = attempt.known,
            "sign-in locked for one address after repeated failures"
        );
        audit_anonymous(
            state,
            "auth.account_locked",
            &attempt.account,
            &attempt.ip_text,
            serde_json::json!({ "method": r.method, "lockSeconds": secs, "scope": "address" }),
            now,
        )
        .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Session endpoints
// ---------------------------------------------------------------------------

/// Who is signed in, plus the CSRF token.
#[utoipa::path(
    get,
    path = "/auth/session",
    tag = "auth",
    security(("session" = [])),
    responses(
        (status = 200, description = "The current session", body = SessionResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn session(
    State(state): State<AppState>,
    current: CurrentSession,
) -> Json<SessionResponse> {
    let _ = state;
    Json(SessionResponse {
        user: UserView::from(&current.session.user),
        session: SessionInfo::from(&current.session),
        csrf_token: current.csrf_token,
    })
}

/// Sign out: deletes the session and clears the cookie.
#[utoipa::path(
    post,
    path = "/auth/logout",
    tag = "auth",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 204, description = "Signed out; cookie cleared"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
    )
)]
pub async fn logout(State(state): State<AppState>, current: CurrentSession) -> ApiResult<Response> {
    let hash = current.token_hash;
    state
        .db()
        .call(move |c| store::delete_session(c, &hash))
        .await?;
    // A background sync of theirs ends now (it is tried again later, and only
    // while another session of theirs is still active).
    state.stop_background_sync_of(&current.session.user.public_id);
    // Pictures loaded with Load Images are not kept past signing out.
    state.forget_loaded_images_of(&current.session.user.public_id);
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, clear_cookie(session_cookie(&state)))],
    )
        .into_response())
}

/// Current and new password.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangePasswordRequest {
    /// The current password. Write-only.
    #[schema(value_type = String, format = Password, write_only)]
    pub current_password: SecretString,
    /// The new password: at least 12 characters, at most 256, not the email address.
    /// Write-only.
    #[schema(value_type = String, format = Password, write_only)]
    pub new_password: SecretString,
}

/// Change the signed-in person's password.
///
/// Signs out every session of this person, including other browsers, ends their
/// pending sign-ins, forgets their trusted browsers, and returns a new session
/// (new cookie and CSRF token) for this one. The new session keeps how this one
/// was signed in (method and second step) and how long it is confirmed.
/// Wrong current passwords count towards the same per-person lock as "Confirm It
/// Is You" with a password.
#[utoipa::path(
    post,
    path = "/auth/password",
    tag = "auth",
    security(("session" = [], "csrf" = [])),
    request_body = ChangePasswordRequest,
    responses(
        (status = 200, description = "Password changed; new session cookie set", body = SessionResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 422, description = "`validation_failed`: wrong current password (`currentPassword`, code `incorrect`) or new password breaks the policy (`newPassword`)", body = ApiError),
        (status = 429, description = "`rate_limited`: too many wrong current passwords for this person, or the server is busy (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentSession,
    ApiJson(body): ApiJson<ChangePasswordRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let user = current.session.user.clone();
    if !verify_own_password(&state, &user, &body.current_password, now).await? {
        let mut e = Errors::default();
        e.add(
            "currentPassword",
            "incorrect",
            "The current password is incorrect.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    if let Err(v) = check_policy(body.new_password.expose(), &user.email) {
        let mut e = Errors::default();
        e.add("newPassword", "policy", v.message());
        return Err(AppError::validation(e.into_vec()));
    }
    let phc = state
        .hasher()
        .hash(body.new_password.to_zeroizing(), Lane::Authenticated)
        .await?;
    let st = state.clone();
    let kind = current.session.kind;
    let second_step = current.session.second_step;
    // B1 (design/mockups/passkeys.html): the passkey marker goes with the
    // new session, so it still ends when its key is removed (D15, D28).
    let first_step = current.session.first_step.clone();
    let passkey_id = current.session.passkey_id;
    // The password was typed, but with two-step verification on that confirms
    // nothing: the new session is confirmed for exactly as long as this one.
    let confirmed_until = current.session.confirmed_until;
    let ip_text = ip.to_string();
    let current_hash = current.token_hash;
    let label = label_of(&headers);
    let uid = user.id;
    let opened = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // The session may have ended while the password was hashed (signed
            // out elsewhere, reset): then nothing changes. The new session keeps
            // exactly how this one was signed in, never a default.
            let Some(origin) = store::session_origin(&tx, &current_hash)? else {
                return Ok(None);
            };
            let method = origin.method.as_str();
            store::set_password(&tx, user.id, &phc, now)?;
            // Reset WeMailIt Password D12: the person's own change stops an
            // open password link (a link-set password is the link's own route).
            super::password_links::withdraw_for_own_change(&tx, &user, &ip_text, now)?;
            store::delete_user_sessions(&tx, user.id)?;
            let forgotten = store::delete_user_trusted_browsers(&tx, user.id)?;
            // The new session opens exactly the mail the old one could.
            let verified = origin.verified_endpoint.as_deref();
            let out = start_session(
                &tx,
                st.keys(),
                &user,
                &SessionStart {
                    kind,
                    method,
                    second_step,
                    client_ip: Some(ip_text.clone()),
                    label: &label,
                    verified_endpoint: verified,
                    replaces: None,
                    first_step: Some(&first_step),
                    passkey_id,
                    proof: SessionProof::Keep(confirmed_until),
                },
                now,
            )?;
            // D28: the keys are listed next (`POST
            // /account/passkeys/password-change-review`); the review records
            // how many were kept and removed. Only this new session may run
            // it, once, within the review time. Never in a recovery session:
            // it cannot remove keys (passkeysweb-sec-recheck A).
            if kind != SessionKind::Recovery {
                store::set_password_review(
                    &tx,
                    &crate::crypto::hash_token(&out.0),
                    now + super::passkeys::PASSWORD_REVIEW_SECONDS,
                )?;
            }
            let keys = store::passkeys::count(&tx, user.id)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(user.id),
                    actor: &user.email,
                    action: "auth.password_changed",
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({
                        "sessionsRevoked": true,
                        "trustedBrowsersForgotten": forgotten,
                        "passkeysToReview": keys,
                    }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(Some(out))
        })
        .await?;
    let Some((token, resp)) = opened else {
        return Err(AppError::unauthenticated());
    };
    // Its pending sign-ins ended: so do the mailboxes waiting for them.
    state.deferred_mailboxes().forget_user(uid, None);
    // A new password holds their scheduled messages for a check (Send
    // Later M5).
    crate::later::hold_for_check(&state, uid).await;
    Ok(signed_in_response(&state, &token, resp, None))
}

/// Checks the signed-in person's own WeMailIt password (changing it, "Confirm It
/// Is You"). Keyed on the person only, so anonymous sign-in failures never count
/// here; the failure is counted before the check (see [`check_throttles`]) and
/// given back only on success or when the password was not checked.
///
/// # Errors
///
/// `429` while locked or when the hashing lane is busy.
pub(super) async fn verify_own_password(
    state: &AppState,
    user: &User,
    password: &SecretString,
    now: i64,
) -> ApiResult<bool> {
    let throttle = state.throttle();
    let policy = throttle.policies.password_change;
    let user_key = user.id.to_string();
    let reserved = throttle
        .reserve_failure(Scope::PasswordChange, &user_key, policy, now)
        .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))?;
    let uid = user.id;
    let phc = match state.db().call(move |c| store::password_of(c, uid)).await {
        Ok(p) => p,
        Err(e) => {
            throttle.release_failure(Scope::PasswordChange, &user_key, reserved, policy, now);
            return Err(e.into());
        }
    };
    let ok = match state
        .hasher()
        .verify(password.to_zeroizing(), phc, Lane::Authenticated)
        .await
    {
        Ok(ok) => ok,
        Err(e) => {
            throttle.release_failure(Scope::PasswordChange, &user_key, reserved, policy, now);
            return Err(e.into());
        }
    };
    if ok {
        throttle.success(Scope::PasswordChange, &user_key, now);
    } else if let Some(secs) = reserved.lock {
        tracing::warn!(
            lock_seconds = secs,
            "password confirmation locked for one person after repeated failures"
        );
    }
    Ok(ok)
}
