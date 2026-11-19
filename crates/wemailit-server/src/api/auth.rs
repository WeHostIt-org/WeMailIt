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
//!   every session of that user and issues a new one for the caller.
//! - At most [`store::MAX_SESSIONS_PER_USER`] sessions per user; older ones are
//!   removed.
//!
//! # Uniform failures
//!
//! Unknown address, wrong password, disabled account, account without a password,
//! and (for recovery) a non-administrator all produce the same `401
//! invalid_credentials` after a full Argon2 verification (against a dummy hash when
//! there is no account), and count against the same per-address throttle.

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
use crate::crypto::{hash_token, Keyring, Token};
use crate::net::throttle_key;
use crate::password::{self, check_policy};
use crate::settings::{normalize_email, Errors, SecretString, SsoProviderType};
use crate::store::{self, NewAudit, NewSession, Role, Session, SessionKind, User};
use crate::throttle::Scope;
use crate::AppState;

/// Idle timeout of a standard session: 12 hours.
pub const STANDARD_IDLE: i64 = 12 * 3600;
/// Absolute lifetime of a standard session: 7 days.
pub const STANDARD_ABSOLUTE: i64 = 7 * 24 * 3600;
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
    let spec = session_cookie(state);
    let Some(token) = cookie(req.headers(), spec.name).map(Zeroizing::new) else {
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    let hash = hash_token(&token);
    let now = state.clock().now();
    let session = state
        .db()
        .call(move |c| store::live_session(c, &hash, now))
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
    /// Two-step verification should be set up at this sign-in. Two-step verification
    /// is not available yet, so this is informational only.
    pub two_step_setup_required: bool,
}

impl From<&User> for UserView {
    fn from(u: &User) -> Self {
        Self {
            id: u.public_id.clone(),
            name: u.name.clone(),
            email: u.email.clone(),
            role: u.role,
            two_step_setup_required: u.two_step_setup_required,
        }
    }
}

/// Session timing.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    /// `standard`, or `recovery` for the administrator recovery sign-in.
    pub kind: SessionKind,
    /// Absolute expiry (Unix seconds).
    pub expires_at: i64,
    /// Expiry if there is no further activity (Unix seconds).
    pub idle_expires_at: i64,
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
        session: SessionInfo {
            kind: session.kind,
            expires_at: session.expires_at,
            idle_expires_at: session.idle_expires_at(),
        },
        csrf_token: keys.csrf_token(CSRF_PURPOSE, token),
    }
}

/// Creates a session for `user` (synchronously, inside a database transaction) and
/// deletes `replaces` if given. Returns the token and the response body.
///
/// # Errors
///
/// Database or random number generator failures.
pub fn start_session(
    conn: &rusqlite::Connection,
    keys: &Keyring,
    user: &User,
    kind: SessionKind,
    client_ip: Option<String>,
    replaces: Option<[u8; 32]>,
    now: i64,
) -> anyhow::Result<(Zeroizing<String>, SessionResponse)> {
    if let Some(old) = replaces {
        store::delete_session(conn, &old)?;
    }
    let (idle, absolute) = match kind {
        SessionKind::Standard => (STANDARD_IDLE, STANDARD_ABSOLUTE),
        SessionKind::Recovery => (RECOVERY_IDLE, RECOVERY_ABSOLUTE),
    };
    let token = Token::generate()?;
    store::insert_session(
        conn,
        &NewSession {
            token_hash: &token.hash,
            user_id: user.id,
            kind,
            idle_timeout: idle,
            expires_at: now + absolute,
            client_ip,
        },
        now,
    )?;
    let session = Session {
        user: user.clone(),
        kind,
        last_seen_at: now,
        idle_timeout: idle,
        expires_at: now + absolute,
    };
    let body = session_response(keys, &session, &token.value);
    Ok((token.value, body))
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
    /// Usable now. Always `false` in this version: Mailbox Login is not implemented
    /// yet.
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
    /// Usable now. Always `false` in this version: the `OpenID` Connect flow is not
    /// implemented yet.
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
    let (completed, stored, providers) = state
        .db()
        .call(|c| {
            Ok((
                store::setup_completed(c)?,
                store::sign_in(c)?,
                store::providers(c)?,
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
                available: false,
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
                        .map(|p| SsoButton {
                            slug: p.slug,
                            button_name: p.button_name,
                            provider_type: p.provider_type,
                            available: false,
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

/// Email address and password.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginRequest {
    /// Email address.
    #[schema(example = "dana@example.com")]
    pub email: String,
    /// Password. Write-only.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Standard,
    Recovery,
}

/// Sign in with a local account (Local Accounts must be on).
///
/// Sets the session cookie and returns the session. Any previous session cookie on
/// this browser is invalidated.
#[utoipa::path(
    post,
    path = "/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionResponse,
         headers(("Set-Cookie" = String, description = "Session cookie"))),
        (status = 401, description = "`invalid_credentials`", body = ApiError),
        (status = 403, description = "`method_disabled` (Local Accounts is off) or `csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_required`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(body): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    sign_in(&state, ip, &headers, body, Mode::Standard).await
}

/// Administrator recovery sign-in.
///
/// Works even when Local Accounts is off, for administrators only, and is not listed
/// by `/auth/methods`. Throttled more strictly than normal sign-in. The session is a
/// short `recovery` session. Every attempt is recorded in the audit log.
#[utoipa::path(
    post,
    path = "/auth/recovery",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionResponse,
         headers(("Set-Cookie" = String, description = "Session cookie"))),
        (status = 401, description = "`invalid_credentials`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_required`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn recovery(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(body): ApiJson<LoginRequest>,
) -> ApiResult<Response> {
    sign_in(&state, ip, &headers, body, Mode::Recovery).await
}

fn throttled(r: Result<(), crate::throttle::RetryAfter>) -> ApiResult<()> {
    r.map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))
}

/// The throttling key for an email address as typed: normalised when valid,
/// otherwise trimmed, lowercased and truncated, so unknown and malformed addresses
/// are throttled exactly like real ones.
fn account_key(email: &str) -> String {
    normalize_email(email)
        .unwrap_or_else(|| email.trim().to_lowercase().chars().take(320).collect())
}

async fn sign_in(
    state: &AppState,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    body: LoginRequest,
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

    let ip_key = throttle_key(ip);
    let account = account_key(&body.email);
    let account_scope = check_throttles(state, mode, &ip_key, &account, now)?;

    let lookup = normalize_email(&body.email);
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
    let verified = state
        .hasher()
        .verify(body.password.to_zeroizing(), phc.clone())
        .await?;
    let user = found.map(|(u, _)| u).filter(|u| {
        verified && !u.disabled && (mode == Mode::Standard || u.role == Role::Administrator)
    });
    let ip_text = ip.to_string();

    let Some(user) = user else {
        record_failure(state, mode, &ip_key, account_scope, &account, &ip_text, now).await?;
        return Err(AppError::invalid_credentials());
    };

    state.throttle().account_success(account_scope, &account);

    // Upgrade the hash if the parameters changed since it was made.
    let rehash = match &phc {
        Some(h) if password::needs_rehash(h) => {
            Some(state.hasher().hash(body.password.to_zeroizing()).await?)
        }
        _ => None,
    };

    let old = cookie(headers, session_cookie(state).name).map(|t| hash_token(&t));
    let kind = match mode {
        Mode::Standard => SessionKind::Standard,
        Mode::Recovery => SessionKind::Recovery,
    };
    let st = state.clone();
    let (token, body) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if let Some(h) = &rehash {
                store::set_password(&tx, user.id, h, now)?;
            }
            let out = start_session(&tx, st.keys(), &user, kind, Some(ip_text.clone()), old, now)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(user.id),
                    actor: &user.email,
                    action: if kind == SessionKind::Recovery {
                        "auth.recovery_signed_in"
                    } else {
                        "auth.signed_in"
                    },
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({ "method": "password" }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(out)
        })
        .await?;
    Ok(signed_in_response(state, &token, body, None))
}

/// Refuses the attempt if the client address or the account is throttled, and
/// counts it. Returns the per-account scope for this mode.
fn check_throttles(
    state: &AppState,
    mode: Mode,
    ip_key: &str,
    account: &str,
    now: i64,
) -> ApiResult<Scope> {
    let throttle = state.throttle();
    let p = throttle.policies;
    let account_scope = match mode {
        Mode::Standard => {
            throttled(throttle.hit(Scope::LoginIpAttempts, ip_key, p.login_ip_attempts, now))?;
            throttled(throttle.check(Scope::LoginIpFailures, ip_key, p.login_ip_failures, now))?;
            Scope::LoginAccount
        }
        Mode::Recovery => {
            throttled(throttle.hit(
                Scope::RecoveryIpAttempts,
                ip_key,
                p.recovery_ip_attempts,
                now,
            ))?;
            Scope::RecoveryAccount
        }
    };
    throttled(throttle.check_account(account_scope, account, now))?;
    Ok(account_scope)
}

/// Counts a failed sign-in against the client address and the account, and records
/// recovery failures and new lockouts in the audit log.
async fn record_failure(
    state: &AppState,
    mode: Mode,
    ip_key: &str,
    account_scope: Scope,
    account: &str,
    ip_text: &str,
    now: i64,
) -> ApiResult<()> {
    let throttle = state.throttle();
    let p = throttle.policies;
    let policy = match mode {
        Mode::Standard => {
            let _ = throttle.hit(Scope::LoginIpFailures, ip_key, p.login_ip_failures, now);
            p.login_account
        }
        Mode::Recovery => p.recovery_account,
    };
    let locked = throttle.account_failure(account_scope, account, policy, now);
    let method = if mode == Mode::Recovery {
        "recovery"
    } else {
        "password"
    };
    let mut events = Vec::new();
    if mode == Mode::Recovery {
        events.push(("auth.recovery_failed", serde_json::json!({})));
    }
    if let Some(secs) = locked {
        tracing::warn!(
            method,
            lock_seconds = secs,
            "sign-in locked after repeated failures"
        );
        events.push((
            "auth.account_locked",
            serde_json::json!({ "method": method, "lockSeconds": secs }),
        ));
    }
    if events.is_empty() {
        return Ok(());
    }
    let ip_text = ip_text.to_owned();
    let actor = account.to_owned();
    state
        .db()
        .call(move |c| {
            for (action, details) in events {
                store::audit(
                    c,
                    &NewAudit {
                        actor_user_id: None,
                        actor: &actor,
                        action,
                        client_ip: Some(&ip_text),
                        details,
                    },
                    now,
                )?;
            }
            Ok(())
        })
        .await?;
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
        session: SessionInfo {
            kind: current.session.kind,
            expires_at: current.session.expires_at,
            idle_expires_at: current.session.idle_expires_at(),
        },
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
/// Signs out every session of this person, including other browsers, and returns a
/// new session (new cookie and CSRF token) for this one.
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
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<ChangePasswordRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let user = current.session.user.clone();
    let throttle = state.throttle();
    let p = throttle.policies;
    let ip_key = throttle_key(ip);
    throttled(throttle.check_account(Scope::LoginAccount, &user.email, now))?;
    throttled(throttle.check(Scope::LoginIpFailures, &ip_key, p.login_ip_failures, now))?;

    let uid = user.id;
    let phc = state.db().call(move |c| store::password_of(c, uid)).await?;
    let ok = state
        .hasher()
        .verify(body.current_password.to_zeroizing(), phc)
        .await?;
    if !ok {
        let _ = throttle.hit(Scope::LoginIpFailures, &ip_key, p.login_ip_failures, now);
        throttle.account_failure(Scope::LoginAccount, &user.email, p.login_account, now);
        let mut e = Errors::default();
        e.add(
            "currentPassword",
            "incorrect",
            "The current password is incorrect.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    throttle.account_success(Scope::LoginAccount, &user.email);
    if let Err(v) = check_policy(body.new_password.expose(), &user.email) {
        let mut e = Errors::default();
        e.add("newPassword", "policy", v.message());
        return Err(AppError::validation(e.into_vec()));
    }
    let phc = state
        .hasher()
        .hash(body.new_password.to_zeroizing())
        .await?;
    let st = state.clone();
    let kind = current.session.kind;
    let ip_text = ip.to_string();
    let (token, resp) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            store::set_password(&tx, user.id, &phc, now)?;
            store::delete_user_sessions(&tx, user.id)?;
            let out = start_session(
                &tx,
                st.keys(),
                &user,
                kind,
                Some(ip_text.clone()),
                None,
                now,
            )?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(user.id),
                    actor: &user.email,
                    action: "auth.password_changed",
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({ "sessionsRevoked": true }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(out)
        })
        .await?;
    Ok(signed_in_response(&state, &token, resp, None))
}
