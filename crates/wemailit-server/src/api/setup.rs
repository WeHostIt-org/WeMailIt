//! First-time setup.
//!
//! While setup is incomplete the server prints a setup code to its log (see
//! [`crate::setup_code`]). `POST /setup/session` exchanges the code for a setup
//! session: an `HttpOnly` cookie (`__Host-wemailit_setup`, `SameSite=Strict`, one hour)
//! plus a CSRF token. The wizard then calls the other `/setup/*` endpoints and
//! finally `POST /setup/complete`, which saves everything in one transaction, creates
//! the administrator, destroys the setup code and all setup sessions, and signs the
//! administrator in.
//!
//! After completion every `/setup/*` endpoint except `GET /setup/status` answers
//! `409 setup_completed`. Completion is race-safe: the transaction flips
//! `setup_state.completed_at` with `... WHERE completed_at IS NULL` and aborts if no
//! row changed, so two concurrent requests cannot both create an administrator.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::admin::{apply_mail_server, apply_sign_in, new_public_id};
use super::auth::SessionResponse;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{
    clear_cookie, cookie, csrf_header, set_cookie, ApiJson, ClientIp, CookieSpec,
};
use super::two_step::PendingSignInResponse;
use crate::crypto::{ct_eq, hash_token, Keyring, Token};
use crate::password::{check_policy, Lane};
use crate::settings::{
    normalize_email, parse_host, text, validate_mail_server, validate_sign_in, Errors,
    GeneralSettings, MailServer, MailServerInput, SecretChange, SecretString, SignInConfig,
    SignInMethodsInput, SsoProviderType, GOOGLE_ISSUER,
};
use crate::setup_code;
use crate::store::{self, NewAudit, NewUser, Role, SessionKind};
use crate::throttle::Scope;
use crate::AppState;

/// Lifetime of a setup session: 1 hour (absolute).
pub const SETUP_SESSION_LIFETIME: i64 = 3600;

const CSRF_PURPOSE: &[u8] = b"setup";

/// The setup cookie's attributes.
pub fn setup_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_setup"
        } else {
            "wemailit_setup"
        },
        same_site: "Strict",
        secure: state.secure_cookies(),
    }
}

/// The setup session of the current request, inserted by the route guard.
#[derive(Debug, Clone)]
pub struct SetupSession {
    /// Hash of the setup token.
    pub token_hash: [u8; 32],
    /// CSRF token for this setup session.
    pub csrf_token: String,
    /// Expiry (Unix seconds).
    pub expires_at: i64,
}

impl axum::extract::FromRequestParts<AppState> for SetupSession {
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &AppState,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(
            parts
                .extensions
                .get::<Self>()
                .cloned()
                .ok_or_else(setup_session_required),
        )
    }
}

fn setup_session_required() -> AppError {
    AppError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::SetupSessionRequired,
        "Enter the setup code to continue.",
    )
}

/// After a code is replaced, no code is checked for this many seconds (server-wide),
/// so wrong codes cannot rotate the code (and end setup sessions) in a tight loop.
pub const CODE_REPLACED_PAUSE: i64 = 60;

/// Checks a presented setup code (already hashed) in one transaction: opens a setup
/// session on a match, otherwise counts the failure and replaces the code after
/// [`setup_code::MAX_FAILURES`]. A code that is not even well-formed (`None`) is
/// wrong but not counted.
fn check_setup_code(
    c: &mut Connection,
    keys: &Keyring,
    presented: Option<&[u8]>,
    ip_text: &str,
    now: i64,
) -> anyhow::Result<CodeOutcome> {
    let tx = store::write_tx(c)?;
    if store::setup_completed(&tx)? {
        return Ok(CodeOutcome::Completed);
    }
    let Some((stored, failures)) = store::setup_code(&tx)? else {
        anyhow::bail!("setup is incomplete but no setup code is stored");
    };
    if presented.is_some_and(|h| ct_eq(h, &stored)) {
        let token = Token::generate()?;
        let expires_at = now + SETUP_SESSION_LIFETIME;
        store::insert_setup_session(&tx, &token.hash, now, expires_at)?;
        store::set_setup_failures(&tx, 0)?;
        store::audit(
            &tx,
            &NewAudit {
                actor_user_id: None,
                actor: "setup",
                action: "setup.code_accepted",
                client_ip: Some(ip_text),
                details: serde_json::json!({}),
            },
            now,
        )?;
        tx.commit()?;
        return Ok(CodeOutcome::Accepted(token, expires_at));
    }
    if presented.is_none() {
        return Ok(CodeOutcome::Wrong);
    }
    let failures = failures + 1;
    if failures >= setup_code::MAX_FAILURES {
        let code = setup_code::generate()?;
        let n = setup_code::normalize(&code)
            .ok_or_else(|| anyhow::anyhow!("generated setup code failed to normalise"))?;
        store::set_setup_code(&tx, &keys.setup_code_hash(&n), now)?;
        store::audit(
            &tx,
            &NewAudit {
                actor_user_id: None,
                actor: "setup",
                action: "setup.code_replaced",
                client_ip: Some(ip_text),
                details: serde_json::json!({ "reason": "too_many_wrong_attempts" }),
            },
            now,
        )?;
        tx.commit()?;
        Ok(CodeOutcome::Replaced(code))
    } else {
        store::set_setup_failures(&tx, failures)?;
        tx.commit()?;
        Ok(CodeOutcome::Wrong)
    }
}

/// Requires a live setup session while setup is incomplete (and the CSRF token on
/// unsafe methods). Inserts [`SetupSession`].
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize(state: &AppState, req: &mut Request) -> Result<(), Box<Response>> {
    let spec = setup_cookie(state);
    let token = cookie(req.headers(), spec.name).map(Zeroizing::new);
    let hash = token.as_ref().map(|t| hash_token(t));
    let now = state.clock().now();
    let (completed, expiry) = state
        .db()
        .call(move |c| {
            let completed = store::setup_completed(c)?;
            let expiry = match hash {
                Some(h) if !completed => store::setup_session_expiry(c, &h, now)?,
                _ => None,
            };
            Ok((completed, expiry))
        })
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    if completed {
        return Err(Box::new(AppError::setup_completed().into_response()));
    }
    let (Some(token), Some(hash), Some(expires_at)) = (token, hash, expiry) else {
        let mut res = setup_session_required().into_response();
        res.headers_mut()
            .append(axum::http::header::SET_COOKIE, clear_cookie(spec));
        return Err(Box::new(res));
    };
    if super::is_unsafe(req.method()) {
        let ok = csrf_header(req.headers())
            .is_some_and(|t| state.keys().verify_csrf(CSRF_PURPOSE, &token, t));
        if !ok {
            return Err(Box::new(AppError::csrf().into_response()));
        }
    }
    let csrf_token = state.keys().csrf_token(CSRF_PURPOSE, &token);
    req.extensions_mut().insert(SetupSession {
        token_hash: hash,
        csrf_token,
        expires_at,
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// GET /setup/status
// ---------------------------------------------------------------------------

/// Whether the server still needs to be set up.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    /// `true` until `POST /setup/complete` succeeds.
    pub setup_required: bool,
}

/// Whether setup is required. Public.
#[utoipa::path(
    get,
    path = "/setup/status",
    tag = "setup",
    responses((status = 200, description = "Setup status", body = SetupStatus))
)]
pub async fn status(State(state): State<AppState>) -> ApiResult<Json<SetupStatus>> {
    let completed = state.db().call(|c| store::setup_completed(c)).await?;
    Ok(Json(SetupStatus {
        setup_required: !completed,
    }))
}

// ---------------------------------------------------------------------------
// POST /setup/session
// ---------------------------------------------------------------------------

/// The setup code from the server log.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupSessionRequest {
    /// `XXXX-XXXX-XXXX`; case, spaces and dashes are ignored. Write-only.
    #[schema(value_type = String, format = Password, write_only, example = "ABCD-EFGH-JKLM")]
    pub setup_code: SecretString,
}

/// A setup session.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupSessionResponse {
    /// Send in `X-CSRF-Token` on the other setup requests.
    pub csrf_token: String,
    /// When the setup session ends (Unix seconds). Enter the code again after that.
    pub expires_at: i64,
}

enum CodeOutcome {
    Accepted(Token, i64),
    Wrong,
    Replaced(Zeroizing<String>),
    Completed,
}

/// Exchange the setup code for a setup session.
///
/// Wrong codes count towards a limit of five per code; the fifth replaces the code
/// with a new one printed to the server log (`setup_code_replaced`) and ends every
/// open setup session. Input that cannot be a setup code (wrong length or
/// characters) is refused without counting. After a replacement no code is checked
/// for a minute (`rate_limited`). Also throttled per client address.
#[utoipa::path(
    post,
    path = "/setup/session",
    tag = "setup",
    request_body = SetupSessionRequest,
    responses(
        (status = 200, description = "Setup session started; setup cookie set", body = SetupSessionResponse,
         headers(("Set-Cookie" = String, description = "Setup session cookie"))),
        (status = 401, description = "`invalid_setup_code` or `setup_code_replaced`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed` (checked before any code or attempt is counted)", body = ApiError),
        (status = 429, description = "`rate_limited`: too many attempts from this address, or codes are not checked for a minute after the code was replaced", body = ApiError),
    )
)]
pub async fn create_session(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(body): ApiJson<SetupSessionRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    // Once set up, refuse without touching the throttle maps.
    if state.db().call(|c| store::setup_completed(c)).await? {
        return Err(AppError::setup_completed());
    }
    let p = state.throttle().policies;
    state
        .throttle()
        .hit_ip(Scope::SetupIpAttempts, ip, p.setup_ip_attempts, now)
        .map_err(|r| AppError::rate_limited(r.0))?;
    let paused_until = state.setup_code_paused_until();
    if paused_until > now {
        return Err(AppError::rate_limited(paused_until - now));
    }

    let normalized = setup_code::normalize(body.setup_code.expose());
    let presented = normalized.as_ref().map(|n| state.keys().setup_code_hash(n));
    let st = state.clone();
    let ip_text = ip.to_string();
    let outcome = state
        .db()
        .call(move |c| check_setup_code(c, st.keys(), presented.as_deref(), &ip_text, now))
        .await?;

    match outcome {
        CodeOutcome::Accepted(token, expires_at) => {
            let spec = setup_cookie(&state);
            let body = SetupSessionResponse {
                csrf_token: state.keys().csrf_token(CSRF_PURPOSE, &token.value),
                expires_at,
            };
            Ok((
                [(
                    axum::http::header::SET_COOKIE,
                    set_cookie(spec, &token.value, SETUP_SESSION_LIFETIME),
                )],
                Json(body),
            )
                .into_response())
        }
        CodeOutcome::Wrong => Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::InvalidSetupCode,
            "That setup code is not correct.",
        )),
        CodeOutcome::Replaced(code) => {
            state.pause_setup_code(now + CODE_REPLACED_PAUSE);
            tracing::warn!(
                pause_seconds = CODE_REPLACED_PAUSE,
                "five wrong setup codes were entered; a new setup code was generated, open setup \
                 sessions were ended, and codes are not checked for a minute"
            );
            state.announce_setup_code(&code);
            Err(AppError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::SetupCodeReplaced,
                "Too many wrong setup codes. A new setup code has been printed in the server log.",
            ))
        }
        CodeOutcome::Completed => Err(AppError::setup_completed()),
    }
}

/// The current setup session (for example after a page reload).
#[utoipa::path(
    get,
    path = "/setup/session",
    tag = "setup",
    security(("setupSession" = [])),
    responses(
        (status = 200, description = "The setup session", body = SetupSessionResponse),
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
    )
)]
pub async fn get_session(setup: SetupSession) -> Json<SetupSessionResponse> {
    Json(SetupSessionResponse {
        csrf_token: setup.csrf_token,
        expires_at: setup.expires_at,
    })
}

// ---------------------------------------------------------------------------
// Detection and connection tests (not available yet)
// ---------------------------------------------------------------------------

/// A Mailcow host name to detect settings for.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetectMailServerRequest {
    /// Host name, without `https://`.
    #[schema(example = "mail.example.com")]
    pub host: String,
}

fn not_available(what: &str) -> AppError {
    AppError::new(
        StatusCode::NOT_IMPLEMENTED,
        ErrorCode::NotAvailableYet,
        format!("{what} is not available yet in this version of WeMailIt. Your settings can still be saved."),
    )
}

/// Detect Mailcow settings for a host. **Not available yet**: validates the host
/// name, then answers `501 not_available_yet`. Makes no network connection.
#[utoipa::path(
    post,
    path = "/setup/mail-server/detect",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = DetectMailServerRequest,
    responses(
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed` (field `host`)", body = ApiError),
        (status = 501, description = "`not_available_yet`", body = ApiError),
    )
)]
pub async fn detect_mail_server(
    _setup: SetupSession,
    ApiJson(body): ApiJson<DetectMailServerRequest>,
) -> ApiResult<Response> {
    if parse_host(&body.host).is_none() {
        let mut e = Errors::default();
        e.add(
            "host",
            "invalid",
            "Enter a host name such as mail.example.com, without https:// or a path.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    Err(not_available("Detecting mail server settings"))
}

/// An identity provider to test.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestSsoRequest {
    /// Preset.
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// Issuer or discovery URL (https). Omit for Google.
    #[serde(default)]
    pub issuer: Option<String>,
}

/// Test an identity provider (discovery and signing keys). **Not available yet**:
/// validates the input, then answers `501 not_available_yet`. Makes no network
/// connection.
#[utoipa::path(
    post,
    path = "/setup/sso/test",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = TestSsoRequest,
    responses(
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed` (field `issuer`)", body = ApiError),
        (status = 501, description = "`not_available_yet`", body = ApiError),
    )
)]
pub async fn test_sso(
    _setup: SetupSession,
    ApiJson(body): ApiJson<TestSsoRequest>,
) -> ApiResult<Response> {
    let mut e = Errors::default();
    if body.provider_type == SsoProviderType::Google {
        let issuer = body.issuer.as_deref().map_or("", str::trim);
        if !issuer.is_empty() && issuer.trim_end_matches('/') != GOOGLE_ISSUER {
            e.add(
                "issuer",
                "fixed",
                "Google uses a fixed issuer; leave this empty.",
            );
        }
    } else {
        let issuer = body.issuer.as_deref().unwrap_or("").trim();
        match url::Url::parse(issuer) {
            Ok(u) if u.scheme() == "https" && u.host_str().is_some() => {}
            _ => e.add(
                "issuer",
                "invalid",
                "Enter the issuer's full https:// address.",
            ),
        }
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    Err(not_available("Testing the identity provider connection"))
}

// ---------------------------------------------------------------------------
// POST /setup/complete
// ---------------------------------------------------------------------------

fn yes() -> bool {
    true
}

/// The first administrator.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdministratorInput {
    /// Full name, 1–100 characters.
    #[schema(example = "Dana Reyes")]
    pub name: String,
    /// Email address used to sign in. Need not be a mailbox on this server.
    #[schema(example = "dana@example.com")]
    pub email: String,
    /// At least 12 characters, at most 256, not the email address. Write-only.
    /// (Confirming it is the UI's job.)
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
    /// Ask to set up two-step verification at first sign-in. Default `true`:
    /// completing setup then answers `202` with a pending sign-in at stage
    /// `set_up` instead of a session.
    #[serde(default = "yes")]
    pub two_step_at_first_sign_in: bool,
}

/// Everything the setup wizard collected.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupCompleteRequest {
    /// Language and theme defaults. Optional.
    #[serde(default)]
    pub general: GeneralSettings,
    /// The administrator. Always gets a local password (the recovery path), whatever
    /// sign-in methods are chosen.
    pub administrator: AdministratorInput,
    /// The mail server. Omit or `null` to skip the step.
    #[serde(default)]
    pub mail_server: Option<MailServerInput>,
    /// Sign-in methods. At least one must be enabled.
    pub sign_in_methods: SignInMethodsInput,
}

/// A [`SetupCompleteRequest`] that passed validation.
struct Validated {
    name: String,
    email: String,
    mail: Option<(MailServer, SecretChange)>,
    sign_in: SignInConfig,
}

/// Validates the whole request and reports every problem at once.
fn validate_complete(body: &SetupCompleteRequest) -> ApiResult<Validated> {
    let mut errors = Errors::default();
    let admin = &body.administrator;
    let name = text(&mut errors, "administrator.name", &admin.name, 100);
    let email = normalize_email(&admin.email);
    if email.is_none() {
        errors.add(
            "administrator.email",
            "invalid",
            "Enter a valid email address.",
        );
    }
    if let Err(v) = check_policy(admin.password.expose(), &admin.email) {
        errors.add("administrator.password", "policy", v.message());
    }
    let mail = body
        .mail_server
        .as_ref()
        .map(|m| validate_mail_server(&mut errors, "mailServer", m));
    let sign_in = validate_sign_in(
        &mut errors,
        "signInMethods",
        &body.sign_in_methods,
        mail.is_some(),
        &[],
    );
    match (email, errors.is_empty()) {
        (Some(email), true) => Ok(Validated {
            name,
            email,
            mail,
            sign_in,
        }),
        _ => Err(AppError::validation(errors.into_vec())),
    }
}

/// Finish setup: save the whole configuration atomically, create the administrator,
/// turn off the setup code, and sign the administrator in.
///
/// When two-step verification is asked for the administrator (`twoStepAtFirstSignIn`,
/// or a policy that covers administrators), there is no grace period: the answer is
/// `202` with a pending sign-in at stage `set_up`, and the first session opens only
/// once an authenticator app is confirmed and the recovery codes are saved.
#[utoipa::path(
    post,
    path = "/setup/complete",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = SetupCompleteRequest,
    responses(
        (status = 200, description = "Setup complete; the administrator is signed in (session cookie set, setup cookie cleared)", body = SessionResponse,
         headers(("Set-Cookie" = String, description = "Session cookie; setup cookie cleared"))),
        (status = 202, description = "Setup complete; two-step verification must be set up before the first session (pending sign-in cookie set, setup cookie cleared). Continue with the `/auth/two-step` routes", body = PendingSignInResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed`; `fields` lists every problem", body = ApiError),
        (status = 429, description = "`rate_limited`: the server is busy (`Retry-After` says when to try again)", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: each setup step in order
pub async fn complete(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    setup: SetupSession,
    ApiJson(body): ApiJson<SetupCompleteRequest>,
) -> ApiResult<Response> {
    let Validated {
        name,
        email,
        mail,
        sign_in,
    } = validate_complete(&body)?;
    let admin = &body.administrator;

    let phc = state
        .hasher()
        .hash(admin.password.to_zeroizing(), Lane::Authenticated)
        .await?;
    let now = state.clock().now();
    let st = state.clone();
    let general = body.general;
    let two_step = admin.two_step_at_first_sign_in;
    let ip_text = ip.to_string();
    let setup_hash = setup.token_hash;
    let first = super::two_step::FirstStepDone::from_request(
        &state,
        &headers,
        SessionKind::Standard,
        store::SESSION_METHOD_LOCAL,
        None,
        ip_text.clone(),
    );
    let private_network = body
        .mail_server
        .as_ref()
        .is_some_and(MailServerInput::private_network);

    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if store::setup_completed(&tx)? {
                return Ok(Err(AppError::setup_completed()));
            }
            if store::setup_session_expiry(&tx, &setup_hash, now)?.is_none() {
                return Ok(Err(setup_session_required()));
            }
            if !store::mark_setup_completed(&tx, now)? {
                return Ok(Err(AppError::setup_completed()));
            }
            store::put_general(&tx, &general, now)?;
            apply_mail_server(&tx, st.keys(), mail.as_ref(), private_network, now)?;
            let providers = apply_sign_in(&tx, st.keys(), &sign_in, now)?;

            let public_id = new_public_id()?;
            let user_id = store::insert_user(
                &tx,
                &NewUser {
                    public_id: &public_id,
                    email: &email,
                    name: &name,
                    role: Role::Administrator,
                    two_step_setup_required: two_step,
                },
                now,
            )?;
            store::set_password(&tx, user_id, &phc, now)?;
            let user = store::user_by_id(&tx, user_id)?
                .ok_or_else(|| anyhow::anyhow!("the new administrator was not stored"))?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(user_id),
                    actor: &email,
                    action: "setup.completed",
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({
                        "mailServer": mail.as_ref().map(|(m, _)| match m {
                            crate::settings::MailServer::Mailcow { .. } => "mailcow",
                            crate::settings::MailServer::Other { .. } => "other",
                        }),
                        "localAccounts": sign_in.local.enabled,
                        "mailboxLogin": sign_in.mailbox.enabled,
                        "singleSignOn": sign_in.sso_enabled,
                        "ssoProvidersAdded": providers.added,
                        "twoStepPolicy": sign_in.local.two_step_policy,
                        "twoStepAtFirstSignIn": two_step,
                    }),
                },
                now,
            )?;
            // The first sign-in: with two-step verification asked for (by the
            // policy or the setting above), it is set up now, before any session.
            let opened = super::two_step::open_after_first_step(
                &tx,
                st.keys(),
                &user,
                &first,
                serde_json::json!({ "method": "password", "setup": true }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(opened))
        })
        .await?;
    let opened = result?;
    tracing::info!("first-time setup completed; the setup code no longer works");
    state.refresh_mail_policy().await?;
    Ok(super::two_step::opened_response(
        &state,
        opened,
        vec![clear_cookie(setup_cookie(&state))],
    ))
}
