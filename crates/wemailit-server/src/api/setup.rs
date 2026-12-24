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
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn as Connection;
use zeroize::Zeroizing;

use super::admin::{apply_mail_server, apply_sign_in, new_public_id};
use super::auth::SessionResponse;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{
    clear_cookie, cookie, csrf_header, set_cookie, ApiJson, ClientIp, CookieSpec,
};
use super::two_step::PendingSignInResponse;
use crate::crypto::{ct_eq, hash_token, Keyring, Token};
use crate::oidc::CheckProblem;
use crate::password::{check_policy, Lane};
use crate::settings::{
    normalize_email, parse_host, provider_issuer, text, validate_mail_server, validate_sign_in,
    Errors, GeneralSettings, MailServer, MailServerInput, SecretChange, SecretString, SignInConfig,
    SignInMethodsInput, SsoProviderType,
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
// Detect Settings (Mailcow) and connection tests
// ---------------------------------------------------------------------------

/// A Mailcow host name to detect settings for.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetectMailServerRequest {
    /// Host name or IP address, without `https://`, a port or a path.
    #[schema(example = "mail.example.com")]
    pub host: String,
    /// The administrator states that the mail server is on a private network
    /// (the same checkbox as when saving). Without it, a host that resolves to
    /// a private address is not contacted (`private_network_needed`).
    #[serde(default)]
    pub private_network: bool,
}

/// The outcome of a detection as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DetectOutcome {
    /// The host was looked up and each service was asked; see each one.
    Checked,
    /// The name could not be looked up (no such name, or no answer in time).
    NameNotFound,
    /// The host resolves to a private address and `privateNetwork` was not
    /// set. Nothing was contacted.
    PrivateNetworkNeeded,
    /// The host resolves to an address that detection never contacts
    /// (loopback, link-local, cloud metadata, shared or reserved ranges).
    /// Nothing was contacted.
    AddressNotAllowed,
    /// The name resolves to more than 16 addresses. Nothing was contacted.
    TooManyAddresses,
    /// The server's connection rules refused the host. Nothing was contacted.
    NotAllowedByPolicy,
}

impl From<wemailit_core::Detection> for DetectOutcome {
    fn from(d: wemailit_core::Detection) -> Self {
        use wemailit_core::Detection as D;
        match d {
            D::Checked(_) => Self::Checked,
            D::NameNotFound => Self::NameNotFound,
            D::PrivateNetworkNeeded => Self::PrivateNetworkNeeded,
            D::AddressNotAllowed => Self::AddressNotAllowed,
            D::TooManyAddresses => Self::TooManyAddresses,
            D::NotAllowedByPolicy => Self::NotAllowedByPolicy,
        }
    }
}

/// What one service gave. Never anything the server said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DetectFinding {
    /// It answered as this service over a verified encrypted connection.
    Found,
    /// Nothing answered there in time (or the connection broke before
    /// anything was said).
    NotReachable,
    /// Something answered, but not this service (another protocol, no
    /// `STARTTLS` offered, not a DAV address, a redirect).
    NotOffered,
    /// Something answered in plain text on a port that needs TLS.
    NotEncrypted,
    /// The certificate could not be verified (untrusted, expired, for another
    /// name, or none).
    CertificateProblem,
    /// The secure connection broke off while it was set up, or no TLS version
    /// or cipher was in common.
    TlsFailed,
    /// The WeMailIt server could not load its trust store, so it can check no
    /// certificate (for example a container image without CA certificates).
    TrustStoreUnavailable,
    /// Not asked, because the host itself was refused or not found.
    NotChecked,
}

impl From<wemailit_core::Finding> for DetectFinding {
    fn from(f: wemailit_core::Finding) -> Self {
        use wemailit_core::Finding as F;
        match f {
            F::Found => Self::Found,
            F::NotReachable => Self::NotReachable,
            F::NotOffered => Self::NotOffered,
            F::NotEncrypted => Self::NotEncrypted,
            F::CertificateProblem => Self::CertificateProblem,
            F::TlsFailed => Self::TlsFailed,
            F::TrustStoreUnavailable => Self::TrustStoreUnavailable,
            F::NotChecked => Self::NotChecked,
        }
    }
}

/// How a service is reached. Never unencrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DetectSecurity {
    /// TLS from the first byte.
    Tls,
    /// A plain connection upgraded with `STARTTLS` before anything else.
    Starttls,
    /// HTTPS.
    Https,
}

/// One Mailcow service: where it is looked for and what was found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DetectedService {
    /// The fixed Mailcow port.
    pub port: u16,
    /// The fixed security.
    pub security: DetectSecurity,
    /// What was found.
    pub result: DetectFinding,
}

/// The answer of Detect Settings: a fixed outcome per service, nothing the
/// server said (no banners, certificate details, errors, addresses or timings).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DetectMailServerResponse {
    /// The host, normalised (lower case, no trailing dot).
    pub host: String,
    /// The outcome as a whole.
    pub outcome: DetectOutcome,
    /// IMAP, port 993, TLS.
    pub imap: DetectedService,
    /// SMTP submission, port 587, `STARTTLS`.
    pub smtp: DetectedService,
    /// ManageSieve (filters), port 4190, `STARTTLS`.
    pub sieve: DetectedService,
    /// `SOGo` contacts and calendars, `https://{host}/SOGo/dav/` (port 443).
    pub dav: DetectedService,
}

fn invalid_detect_host() -> AppError {
    let mut e = Errors::default();
    e.add(
        "host",
        "invalid",
        "Enter a host name such as mail.example.com, without https:// or a path.",
    );
    AppError::validation(e.into_vec())
}

/// The key of a setup session in the detection limits.
fn session_key(token_hash: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    token_hash
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Checks the three detection limits (setup session, client address,
/// server-wide) and counts one detection against each only when all three
/// allow it: a refusal by one uses up none of the others.
pub(super) fn hit_detection_limits(
    state: &AppState,
    session: &str,
    ip: std::net::IpAddr,
) -> ApiResult<()> {
    let now = state.clock().now();
    let t = state.throttle();
    let p = t.policies;
    t.check(
        Scope::SetupDetectSession,
        session,
        p.setup_detect_session,
        now,
    )
    .and_then(|()| t.check_ip(Scope::SetupDetectIp, ip, p.setup_detect_ip, now))
    .and_then(|()| t.check(Scope::SetupDetectGlobal, "all", p.setup_detect_global, now))
    .map_err(|r| AppError::rate_limited(r.0))?;
    // Only one detection per setup session runs at a time (the claim), so
    // these counts cannot race past a limit by more than the server-wide
    // number of running detections.
    t.count_n(
        Scope::SetupDetectSession,
        session,
        p.setup_detect_session,
        1,
        now,
    );
    t.count_ip(Scope::SetupDetectIp, ip, p.setup_detect_ip, now);
    t.count_n(
        Scope::SetupDetectGlobal,
        "all",
        p.setup_detect_global,
        1,
        now,
    );
    Ok(())
}

/// Writes the audit row of one detection or provider test.
async fn record_setup_check(
    state: &AppState,
    ip: std::net::IpAddr,
    action: &'static str,
    details: serde_json::Value,
) -> ApiResult<()> {
    let ip_text = ip.to_string();
    let done = state.clock().now();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: None,
                    actor: "setup",
                    action,
                    client_ip: Some(&ip_text),
                    details,
                },
                done,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(())
}

fn detection_busy() -> AppError {
    busy("A detection is already running. Wait for it to finish.")
}

pub(super) fn check_busy() -> AppError {
    busy("A check is already running. Wait for it to finish.")
}

fn busy(message: &str) -> AppError {
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::RateLimited,
            message: message.to_owned(),
            fields: None,
            retry_after_seconds: Some(5),
        },
    }
}

/// Detect Mailcow settings for a host, without credentials.
///
/// Looks the host up once and refuses addresses the server never contacts
/// (loopback, link-local, cloud metadata, shared and reserved ranges; private
/// ranges unless `privateNetwork`; a name with more than 16 addresses). Then
/// asks, at no more than two of the looked-up addresses (the first, and the
/// first of the other address family), Mailcow's fixed services: IMAP `993`
/// (TLS), SMTP submission `587` (`STARTTLS`), ManageSieve `4190`
/// (`STARTTLS`) and exactly one anonymous `PROPFIND` to
/// `https://{host}/SOGo/dav/`; no redirect is followed (a redirect is
/// `not_offered`). Certificates are verified; nothing is sent unencrypted; no
/// password or API key is sent.
///
/// One detection at a time per setup session, at most two server-wide; ten
/// per setup session, ten per client address and a hundred server-wide per
/// 15 minutes, a detection refused by one of these limits counting against
/// none of them (`429 rate_limited`). Takes at most about 17 seconds (5 to
/// look the name up, 10 for the services, asked together, up to 2 for their
/// goodbyes). Each detection that starts is recorded in the audit log
/// (`setup.mail_server_detected`), also when the client goes away before the
/// answer: the detection then stops and is recorded as `cancelled`.
#[utoipa::path(
    post,
    path = "/setup/mail-server/detect",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = DetectMailServerRequest,
    responses(
        (status = 200, description = "What was found (also when nothing was, or the host was refused)", body = DetectMailServerResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed` (field `host`)", body = ApiError),
        (status = 429, description = "`rate_limited`: a detection is already running for this setup session or on the server, or too many detections (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn detect_mail_server(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    setup: SetupSession,
    ApiJson(body): ApiJson<DetectMailServerRequest>,
) -> ApiResult<Json<DetectMailServerResponse>> {
    let host = parse_host(&body.host).ok_or_else(invalid_detect_host)?;
    // One at a time per setup session (and a small server-wide cap). Busy
    // attempts do not use up the limits below.
    let Some(claim) = state.claim_setup_detection(setup.token_hash) else {
        return Err(detection_busy());
    };
    hit_detection_limits(&state, &session_key(&setup.token_hash), ip)?;

    // The detection runs in a task of its own that always ends with its
    // audit row and releases the claim. When the client goes away (this
    // future is dropped, and with it `stop`), the task stops the detection,
    // which closes its connections, and records it as cancelled.
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (answer, answered) = tokio::sync::oneshot::channel();
    let task_state = state.clone();
    let private_network = body.private_network;
    let task_host = host.clone();
    tokio::spawn(async move {
        let _claim = claim;
        let engine = task_state.engine().clone();
        let run = engine.detect_mailcow(&task_host, private_network);
        let result = tokio::select! {
            r = run => Some(r),
            _ = stopped => None,
        };
        let details = match &result {
            Some(Ok(detection)) => {
                let services = detection.services();
                Some(serde_json::json!({
                    "host": task_host,
                    "privateNetwork": private_network,
                    "outcome": detection.as_str(),
                    "imap": services.imap.as_str(),
                    "smtp": services.smtp.as_str(),
                    "sieve": services.sieve.as_str(),
                    "dav": services.dav.as_str(),
                }))
            }
            // Nothing was contacted: busy, or not a host name.
            Some(Err(_)) => None,
            None => Some(serde_json::json!({
                "host": task_host,
                "privateNetwork": private_network,
                "outcome": "cancelled",
            })),
        };
        let recorded = match details {
            Some(details) => {
                record_setup_check(&task_state, ip, "setup.mail_server_detected", details).await
            }
            None => Ok(()),
        };
        let _ = answer.send((result, recorded));
    });
    let (result, recorded) = answered.await.map_err(|_| {
        AppError::Internal(anyhow::anyhow!(
            "the detection task ended without an answer"
        ))
    })?;
    drop(stop);
    recorded?;
    let detection = match result {
        Some(Ok(d)) => d,
        Some(Err(e)) if e.code == wemailit_core::ErrorCode::Busy => return Err(detection_busy()),
        Some(Err(_)) => return Err(invalid_detect_host()),
        None => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "the detection was stopped"
            )))
        }
    };

    let services = detection.services();
    let service = |port, security, finding: wemailit_core::Finding| DetectedService {
        port,
        security,
        result: finding.into(),
    };
    Ok(Json(DetectMailServerResponse {
        host,
        outcome: detection.into(),
        imap: service(993, DetectSecurity::Tls, services.imap),
        smtp: service(587, DetectSecurity::Starttls, services.smtp),
        sieve: service(4190, DetectSecurity::Starttls, services.sieve),
        dav: service(443, DetectSecurity::Https, services.dav),
    }))
}

// ---------------------------------------------------------------------------
// Look Up (mail settings published for an email address)
// ---------------------------------------------------------------------------

/// An email address whose domain's published mail settings are looked up.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookUpMailSettingsRequest {
    /// The address. Only its domain decides where the server looks; the
    /// whole address is sent once, to `autoconfig.<domain>`, and is never
    /// logged or recorded.
    #[schema(example = "priya@example.com")]
    pub email: String,
}

/// Where suggested settings came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookupSource {
    /// `https://autoconfig.<domain>/mail/config-v1.1.xml` (the mail
    /// provider's own host; what Mailcow serves).
    AutoconfigHost,
    /// `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml` (the
    /// domain's web site, often run by someone else).
    WellKnown,
}

impl From<wemailit_core::SettingsSource> for LookupSource {
    fn from(s: wemailit_core::SettingsSource) -> Self {
        match s {
            wemailit_core::SettingsSource::AutoconfigHost => Self::AutoconfigHost,
            wemailit_core::SettingsSource::WellKnown => Self::WellKnown,
        }
    }
}

/// Why a source gave no settings. Never the site's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookupProblem {
    /// Nothing published there (404, 410).
    NotPublished,
    /// No answer (no such name, no connection, or an address the server never
    /// fetches from; not told apart).
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// Another error status.
    Refused,
    /// Larger than 64 KB.
    TooLarge,
    /// Not a settings file.
    NotSettings,
    /// A settings file with no encrypted IMAP and SMTP pair with a password
    /// sign-in.
    NoSecureSettings,
    /// It redirected outside the address's domain (not followed).
    RedirectedElsewhere,
    /// A suggested server has an address that is not public, so the
    /// suggestion was dropped.
    ServerNotPublic,
    /// Not asked now: the site had its share of WeMailIt's requests, or asked
    /// WeMailIt to wait. The lookup stops here (the web site is not asked
    /// instead); try again later.
    Busy,
}

impl From<wemailit_core::SourceProblem> for LookupProblem {
    fn from(p: wemailit_core::SourceProblem) -> Self {
        use wemailit_core::SourceProblem as P;
        match p {
            P::NotPublished => Self::NotPublished,
            P::Unreachable => Self::Unreachable,
            P::TimedOut => Self::TimedOut,
            P::Refused => Self::Refused,
            P::TooLarge => Self::TooLarge,
            P::NotSettings => Self::NotSettings,
            P::NoSecureSettings => Self::NoSecureSettings,
            P::RedirectedElsewhere => Self::RedirectedElsewhere,
            P::ServerNotPublic => Self::ServerNotPublic,
            P::Busy => Self::Busy,
        }
    }
}

/// Whether a suggested server is in the address's domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookupHostPlace {
    /// The domain itself or one of its subdomains.
    InDomain,
    /// Another domain: shown as servers elsewhere, confirmed separately.
    Elsewhere,
}

/// What a suggested server's addresses are (looked up, not connected to).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookupHostAddresses {
    /// All public. (A server with any other address is dropped here.)
    Public,
    /// No address now.
    NotFound,
}

/// One suggested server.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedServer {
    /// Host name, in ASCII (an international name in its `xn--` form).
    pub host: String,
    /// 993 or 143 (IMAP), 465 or 587 (SMTP).
    pub port: u16,
    /// `tls` (993, 465) or `starttls` (143, 587). Never unencrypted.
    pub security: DetectSecurity,
    /// In the address's domain or elsewhere.
    pub place: LookupHostPlace,
    /// What its addresses are.
    pub addresses: LookupHostAddresses,
    /// A login name other than the email address, if the file names one
    /// (printable ASCII only).
    pub username: Option<String>,
}

/// Settings a domain publishes: a suggestion the administrator confirms.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoundMailSettings {
    /// Where they came from.
    pub source: LookupSource,
    /// The address that answered (after redirects within the domain),
    /// without its query: never the email address.
    pub source_address: String,
    /// The incoming server.
    pub imap: SuggestedServer,
    /// The outgoing server.
    pub smtp: SuggestedServer,
    /// IMAP and SMTP entries of the file that were refused (unencrypted,
    /// another port, a sign-in WeMailIt cannot do).
    pub refused: u32,
}

/// One source that gave no settings.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TriedSource {
    /// The source.
    pub source: LookupSource,
    /// Why it gave nothing.
    pub problem: LookupProblem,
}

/// What a lookup found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LookUpMailSettingsResponse {
    /// The domain that was asked, in ASCII.
    pub domain: String,
    /// The settings, if a source gave usable ones.
    pub found: Option<FoundMailSettings>,
    /// The sources asked that gave none, in order.
    pub tried: Vec<TriedSource>,
}

fn suggested(
    endpoint: &wemailit_core::ServerEndpoint,
    check: wemailit_core::HostCheck,
    username: Option<String>,
) -> SuggestedServer {
    SuggestedServer {
        host: endpoint.host.clone(),
        port: endpoint.port,
        security: match endpoint.security {
            wemailit_core::TransportSecurity::Tls => DetectSecurity::Tls,
            _ => DetectSecurity::Starttls,
        },
        place: match check.place {
            wemailit_core::HostPlace::InDomain => LookupHostPlace::InDomain,
            wemailit_core::HostPlace::Elsewhere => LookupHostPlace::Elsewhere,
        },
        addresses: match check.addresses {
            wemailit_core::HostAddresses::Public => LookupHostAddresses::Public,
            // Dropped by the server's engine before it gets here; never
            // shown as usable if it ever did.
            wemailit_core::HostAddresses::NotPublic | wemailit_core::HostAddresses::NotFound => {
                LookupHostAddresses::NotFound
            }
        },
        username,
    }
}

impl LookUpMailSettingsResponse {
    fn of(domain: String, found: wemailit_core::MailSettingsLookup) -> Self {
        Self {
            domain,
            found: found.found.map(|f| FoundMailSettings {
                source: f.source.into(),
                source_address: f.source_address,
                imap: suggested(&f.imap, f.imap_host, f.imap_username),
                smtp: suggested(&f.smtp, f.smtp_host, f.smtp_username),
                refused: f.refused,
            }),
            tried: found
                .tried
                .iter()
                .map(|t| TriedSource {
                    source: t.source.into(),
                    problem: t.problem.into(),
                })
                .collect(),
        }
    }
}

fn invalid_lookup_email() -> AppError {
    let mut e = Errors::default();
    e.add(
        "email",
        "invalid",
        "Enter a full email address, such as name@example.com.",
    );
    AppError::validation(e.into_vec())
}

fn lookup_busy() -> AppError {
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::RateLimited,
            message: "A lookup or detection is already running. Wait for it to finish.".to_owned(),
            fields: None,
            retry_after_seconds: Some(5),
        },
    }
}

/// The engine owner of every setup lookup: a fixed label, never derived from
/// the setup token.
const SETUP_LOOKUP_OWNER: &str = "setup-lookup";

/// `429 rate_limited`: too many lookups; `retry_after` seconds.
fn too_many_lookups(retry_after: i64) -> AppError {
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::RateLimited,
            message: "Too many lookups in a short time. Try again later, or enter the servers \
                      yourself."
                .to_owned(),
            fields: None,
            retry_after_seconds: Some(retry_after.max(1)),
        },
    }
}

/// Checks the three lookup limits (setup session, client address,
/// server-wide) and counts one lookup against each only when all three
/// allow it.
fn hit_lookup_limits(state: &AppState, session: &str, ip: std::net::IpAddr) -> ApiResult<()> {
    let now = state.clock().now();
    let t = state.throttle();
    let p = t.policies;
    t.check(
        Scope::SetupLookupSession,
        session,
        p.setup_lookup_session,
        now,
    )
    .and_then(|()| t.check_ip(Scope::SetupLookupIp, ip, p.setup_lookup_ip, now))
    .and_then(|()| t.check(Scope::SetupLookupGlobal, "all", p.setup_lookup_global, now))
    .map_err(|r| too_many_lookups(r.0))?;
    t.count_n(
        Scope::SetupLookupSession,
        session,
        p.setup_lookup_session,
        1,
        now,
    );
    t.count_ip(Scope::SetupLookupIp, ip, p.setup_lookup_ip, now);
    t.count_n(
        Scope::SetupLookupGlobal,
        "all",
        p.setup_lookup_global,
        1,
        now,
    );
    Ok(())
}

/// Writes the audit row of one lookup: the domain and the outcome, never
/// the address.
async fn record_lookup(
    state: &AppState,
    ip: std::net::IpAddr,
    details: serde_json::Value,
) -> ApiResult<()> {
    let ip_text = ip.to_string();
    let done = state.clock().now();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: None,
                    actor: "setup",
                    action: "setup.mail_settings_looked_up",
                    client_ip: Some(&ip_text),
                    details,
                },
                done,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(())
}

/// Look up the mail settings an email address's domain publishes (Look Up,
/// in Use A Different Mail Server), without credentials.
///
/// The server, never the browser, asks
/// `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<address>`
/// (the only request with the address), then, only when that host is not
/// there, `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`. It
/// fetches only over `https` on port 443, from public addresses (never a
/// private, loopback, link-local, cloud metadata or reserved one, nor one of
/// `WEMAILIT_IMAGES_DENY`, also after each of at most three redirects),
/// follows a redirect only within the address's domain, reads at most 64 KB
/// in 10 seconds per source, and nothing else: no SRV records, no
/// autodiscover, no guessed names. Only encrypted IMAP (993 TLS, 143
/// STARTTLS) and SMTP (465 TLS, 587 STARTTLS) with a password sign-in are
/// suggested, TLS preferred. A suggested server whose name resolves to any
/// address that is not public is dropped (`server_not_public`); the
/// administrator's private-network statement never applies to a looked-up
/// server. Nothing is saved and nothing is signed in to.
///
/// One lookup or detection at a time per setup session, at most two
/// server-wide; ten lookups per setup session, ten per client address and a
/// hundred server-wide per 15 minutes, and ten in 10 minutes in the mail
/// engine, shared by every setup session (`429 rate_limited`; a short
/// `Retry-After` while one runs). Takes at most about 27
/// seconds. Each lookup that starts is recorded in the audit log
/// (`setup.mail_settings_looked_up`) with the domain and the outcome, never
/// the address.
#[utoipa::path(
    post,
    path = "/setup/mail-server/look-up",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = LookUpMailSettingsRequest,
    responses(
        (status = 200, description = "What was found (also when nothing was)", body = LookUpMailSettingsResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed` (field `email`)", body = ApiError),
        (status = 429, description = "`rate_limited`: a lookup or detection is already running for this setup session or on the server, or too many lookups (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn look_up_mail_settings(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    setup: SetupSession,
    ApiJson(body): ApiJson<LookUpMailSettingsRequest>,
) -> ApiResult<Json<LookUpMailSettingsResponse>> {
    let email = body.email.trim().to_owned();
    let domain = wemailit_core::lookup_domain(&email).ok_or_else(invalid_lookup_email)?;
    // One network action per setup session at a time (shared with Detect
    // Settings), and a small server-wide cap.
    let Some(claim) = state.claim_setup_detection(setup.token_hash) else {
        return Err(lookup_busy());
    };
    let session = session_key(&setup.token_hash);
    hit_lookup_limits(&state, &session, ip)?;
    // The engine's own limits are per owner: one fixed owner for setup, so
    // nothing derived from the setup token reaches the engine or its log.
    // Its budget is then shared by every setup session, which the route's
    // limits above bound anyway.
    let owner = wemailit_core::OwnerId::new(SETUP_LOOKUP_OWNER)
        .map_err(|_| AppError::Internal(anyhow::anyhow!("setup owner id")))?;

    // As Detect Settings: a task of its own that always ends with its audit
    // row; a client that goes away stops the lookup (recorded `cancelled`).
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (answer, answered) = tokio::sync::oneshot::channel();
    let task_state = state.clone();
    let task_domain = domain.clone();
    tokio::spawn(async move {
        let _claim = claim;
        let handle = task_state.engine().for_owner(owner);
        let run = handle.lookup_mail_settings(email);
        let result = tokio::select! {
            r = run => Some(r),
            _ = stopped => None,
        };
        let details = match &result {
            Some(Ok(found)) => Some(serde_json::json!({
                "domain": task_domain,
                "outcome": if found.found.is_some() { "found" } else { "not_found" },
                "source": found.found.as_ref().map(|f| f.source.as_str()),
                "tried": found.tried.iter().map(|t| t.problem.as_str()).collect::<Vec<_>>(),
            })),
            // Refused before anything was fetched (busy, not an address).
            Some(Err(_)) => None,
            None => Some(serde_json::json!({
                "domain": task_domain,
                "outcome": "cancelled",
            })),
        };
        let recorded = match details {
            Some(details) => record_lookup(&task_state, ip, details).await,
            None => Ok(()),
        };
        let _ = answer.send((result, recorded));
    });
    let (result, recorded) = answered.await.map_err(|_| {
        AppError::Internal(anyhow::anyhow!("the lookup task ended without an answer"))
    })?;
    drop(stop);
    recorded?;
    match result {
        Some(Ok(found)) => Ok(Json(LookUpMailSettingsResponse::of(domain, found))),
        // The engine's budget: try again when its window has passed.
        Some(Err(e)) if wemailit_core::is_lookup_limit(&e) => Err(too_many_lookups(
            i64::try_from(wemailit_core::PERSON_LOOKUP_WINDOW.as_secs()).unwrap_or(600),
        )),
        // A lookup running already, or every place taken: a moment.
        Some(Err(e)) if e.code == wemailit_core::ErrorCode::Busy => Err(lookup_busy()),
        Some(Err(e)) if e.code == wemailit_core::ErrorCode::InvalidInput => {
            Err(invalid_lookup_email())
        }
        Some(Err(e)) => Err(AppError::Internal(anyhow::anyhow!(
            "the lookup failed: {}",
            e.code.as_str()
        ))),
        None => Err(AppError::Internal(anyhow::anyhow!(
            "the lookup was stopped"
        ))),
    }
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
    /// The issuer's host may resolve to private addresses (the provider setting
    /// of the same name). Default `false`.
    #[serde(default)]
    pub private_network: bool,
}

/// What Test Connection found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestSsoOutcome {
    /// The discovery document and signing keys can be used for signing in. The
    /// client id and secret were not checked.
    Connected,
    /// The server does not connect to the issuer's address (private without
    /// `privateNetwork`, or never allowed). Nothing was sent.
    AddressNotAllowed,
    /// No such name, no connection, or no valid certificate.
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// No discovery document at that address.
    NotFound,
    /// The answer is not a usable discovery document.
    NotAProvider,
    /// The provider names another issuer. Often only the last `/` differs.
    IssuerDiffers,
    /// No authorization code flow, `S256` PKCE or client secret sign-in.
    NotSupported,
    /// The signing keys could not be fetched.
    KeysUnavailable,
    /// The provider publishes no signing key the server can use.
    NoSigningKeys,
}

impl From<Result<(), CheckProblem>> for TestSsoOutcome {
    fn from(r: Result<(), CheckProblem>) -> Self {
        match r {
            Ok(()) => Self::Connected,
            Err(CheckProblem::AddressNotAllowed) => Self::AddressNotAllowed,
            Err(CheckProblem::Unreachable) => Self::Unreachable,
            Err(CheckProblem::TimedOut) => Self::TimedOut,
            Err(CheckProblem::NotFound) => Self::NotFound,
            Err(CheckProblem::NotAProvider) => Self::NotAProvider,
            Err(CheckProblem::IssuerDiffers) => Self::IssuerDiffers,
            Err(CheckProblem::NotSupported) => Self::NotSupported,
            Err(CheckProblem::KeysUnavailable) => Self::KeysUnavailable,
            Err(CheckProblem::NoSigningKeys) => Self::NoSigningKeys,
        }
    }
}

/// Fetches a provider's discovery document and signing keys. Returns what was
/// found and the issuer's host (for the audit entry).
pub(super) async fn test_issuer(
    state: &AppState,
    issuer: &str,
    private_network: bool,
) -> (TestSsoOutcome, Option<String>) {
    let outcome = TestSsoOutcome::from(state.oidc().check(issuer, private_network).await);
    let host = url::Url::parse(issuer)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned));
    (outcome, host)
}

/// The answer of Test Connection: a fixed outcome, nothing the provider said.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestSsoResponse {
    /// What was found.
    pub outcome: TestSsoOutcome,
    /// Whether `WEMAILIT_PUBLIC_URL` is set. Without it nobody can sign in through
    /// a provider, whatever the outcome.
    pub public_url_set: bool,
}

/// Test an identity provider: discovery document and signing keys.
///
/// Fetches both with the same rules as a sign-in (public addresses only unless
/// `privateNetwork`, verified certificates, no redirects). The client id and
/// secret are not sent. Shares the limits of Detect Settings: one check at a
/// time per setup session, two server-wide; ten per setup session, ten per
/// client address and a hundred server-wide per 15 minutes. Each test is
/// recorded in the audit log (`setup.sso_tested`), also when the client goes
/// away before the answer.
#[utoipa::path(
    post,
    path = "/setup/sso/test",
    tag = "setup",
    security(("setupSession" = [], "csrf" = [])),
    request_body = TestSsoRequest,
    responses(
        (status = 200, description = "What was found (also when the provider cannot be used)", body = TestSsoResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`setup_session_required`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`setup_completed`", body = ApiError),
        (status = 422, description = "`validation_failed` (field `issuer`)", body = ApiError),
        (status = 429, description = "`rate_limited`: a check is already running, or too many checks (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn test_sso(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    setup: SetupSession,
    ApiJson(body): ApiJson<TestSsoRequest>,
) -> ApiResult<Json<TestSsoResponse>> {
    let mut e = Errors::default();
    let issuer = provider_issuer(&mut e, "issuer", body.provider_type, body.issuer.as_deref());
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    let Some(claim) = state.claim_setup_detection(setup.token_hash) else {
        return Err(check_busy());
    };
    hit_detection_limits(&state, &session_key(&setup.token_hash), ip)?;

    // In a task of its own (at most about 30 seconds), so the audit row is
    // written and the claim held to the end even when the client goes away.
    let private_network = body.private_network;
    let public_url_set = state.public_origin().is_some();
    let outcome = tokio::spawn(async move {
        let _claim = claim;
        let (outcome, host) = test_issuer(&state, &issuer, private_network).await;
        let details = serde_json::json!({
            "host": host,
            "privateNetwork": private_network,
            "outcome": outcome,
        });
        record_setup_check(&state, ip, "setup.sso_tested", details).await?;
        Ok::<_, AppError>(outcome)
    })
    .await
    .map_err(|_| AppError::Internal(anyhow::anyhow!("the test ended without an answer")))??;
    Ok(Json(TestSsoResponse {
        outcome,
        public_url_set,
    }))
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
