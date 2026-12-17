//! Linked desktop apps: linking, check-in and the person's own list.
//!
//! This is the server side of the desktop app contract (decisions 13 to 19);
//! `docs/desktop-link.md` describes it for the app.
//!
//! # Linking (decision 18)
//!
//! 1. The app asks `POST /device-links` (public, limited per address) with its
//!    computer name, platform and version. It gets a request id, a poll token
//!    (only its SHA-256 is stored), the code to show and the page to open in
//!    the system browser (`/link-device?request=<id>`). The request lasts 10
//!    minutes.
//! 2. The person signs in in the browser as usual (password, two-step, single
//!    sign-on), sees which computer asks (`GET /device-links/{requestId}`, as
//!    the app described it, never the code), types the code the app shows and
//!    presses Link This App (`POST .../approve`), or Cancel (`.../deny`). The
//!    server derives the code again and compares it in constant time; the
//!    fifth wrong code cancels the request (owner-approved change to decision
//!    18, 2026-11-30). A link page address sent by someone else is therefore
//!    useless without the code on the person's own screen. The app never sees
//!    the WeMailIt password.
//! 3. The app polls `POST /device-links/{requestId}/poll` with its poll token
//!    until the answer is not `waiting`. The first poll after approval creates
//!    the device and hands out its device token, once: the request is then
//!    `collected` and can never be used again (a replay is told `expired`).
//!
//! The code is not stored: it is an HMAC of the poll token's hash under the
//! server's key, so it cannot be read from the database, and it matches only
//! that request. It is in no answer to the browser, no log and no audit row.
//!
//! # Device token
//!
//! 256 random bits, sent as `Authorization: Bearer <token>` to the
//! [`super::Access::Device`] routes. Only its SHA-256 is stored (unique), so a
//! token identifies exactly one device and that device one person. Lock,
//! Unlink and Block are read on every request, so they apply at the next one.
//!
//! # Check-in (decision 13)
//!
//! At start and every [`super::people::CHECK_IN_SECONDS`]:
//! `POST /device/check-in` reports the app's name, platform, version and how
//! many mail accounts it has (never which), and is told `active`, `locked`
//! (by an administrator, because the person is blocked, or because they must
//! sign in again) or `unlinked`. Without the server for
//! [`super::people::OFFLINE_LIMIT_SECONDS`] the app locks itself.
//!
//! # Signing in again
//!
//! After a person is blocked and allowed again, their apps answer
//! `locked`/`sign_in_required` until the person signs in again in the app:
//! `POST /device/sign-in-requests` starts the same browser flow for that
//! device; only that person can approve it, and collecting it replaces the
//! device token.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{FromRequestParts, Path, Request, State},
    http::{header, request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::admin::new_public_id;
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use super::people::{
    device_status, DeviceStatus, CHECK_IN_SECONDS, OFFLINE_LIMIT_SECONDS, OFFLINE_WARNING_SECONDS,
};
use crate::crypto::{b64url, ct_eq, hash_token, Token};
use crate::store::people::{
    self as pp, CheckIn, DeviceRow, DeviceVerdict, LinkKind, LinkState, NewDevice, NewLinkRequest,
};
use crate::store::{self, NewAudit, SessionKind};
use crate::throttle::Scope;
use crate::AppState;

/// Where the browser page is (`?request=<requestId>` is added).
pub const LINK_PAGE: &str = "/link-device";
/// How often the app should poll a link request (seconds).
pub const POLL_SECONDS: i64 = 3;

const CODE_PURPOSE: &[u8] = b"device-link-code";
/// Letters and digits that cannot be mistaken for each other.
const CODE_ALPHABET: &[u8] = b"ACDEFGHJKMNPQRTUVWXY34679";

/// The code both screens show for a link request: six characters as
/// `XXX-XXX`, derived from the poll token's hash with the server key.
fn link_code(state: &AppState, poll_hash: &[u8]) -> String {
    let mac = state.keys().csrf_token(CODE_PURPOSE, &b64url(poll_hash));
    let chars: Vec<char> = mac
        .bytes()
        .take(6)
        .map(|b| char::from(CODE_ALPHABET[usize::from(b) % CODE_ALPHABET.len()]))
        .collect();
    let s: String = chars.iter().collect();
    format!("{}-{}", &s[..3], &s[3..])
}

/// Wrong codes a request takes before it is cancelled.
pub const MAX_WRONG_CODES: i64 = 5;

/// The letters and digits of a typed code, upper case: case, spaces and the
/// dash do not matter.
fn normalize_code(typed: &str) -> String {
    typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Whether `typed` (already normalised) is the code of request `r`, derived
/// again here and compared in constant time.
fn code_matches(state: &AppState, r: &pp::LinkRequest, typed: &str) -> bool {
    ct_eq(
        normalize_code(&link_code(state, &r.poll_hash)).as_bytes(),
        typed.as_bytes(),
    )
}

/// A secret handed to the desktop app once (a poll token or a device token).
/// Serialised as a plain string in the response; `[redacted]` in `Debug`, so a
/// response logged with `{:?}` never shows it; zeroed on drop.
#[derive(Clone)]
pub struct IssuedSecret(Zeroizing<String>);

impl IssuedSecret {
    fn new(value: &str) -> Self {
        Self(Zeroizing::new(value.to_owned()))
    }
}

impl std::fmt::Debug for IssuedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Serialize for IssuedSecret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

fn rate_limited(retry: crate::throttle::RetryAfter) -> AppError {
    AppError::rate_limited(retry.0)
}

fn not_found() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "No such link request.",
    )
}

fn conflict(message: &str) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

fn field(field: &str, code: &str, message: &str) -> crate::settings::FieldError {
    crate::settings::FieldError {
        field: field.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// Checks one text the app sends about itself.
fn check_text(
    fields: &mut Vec<crate::settings::FieldError>,
    name: &str,
    value: &str,
    max: usize,
) -> String {
    let v = value.trim();
    if v.is_empty() {
        fields.push(field(name, "required", "Required."));
    } else if v.chars().count() > max {
        fields.push(field(name, "too_long", "Too long."));
    } else if v.chars().any(char::is_control) {
        fields.push(field(name, "invalid", "Remove control characters."));
    }
    v.to_owned()
}

// ---------------------------------------------------------------------------
// The device guard
// ---------------------------------------------------------------------------

/// The linked device of the current request, inserted by the device guard.
#[derive(Clone)]
pub struct CurrentDevice {
    /// The device (possibly locked or unlinked: it is told so).
    pub device: DeviceRow,
    /// SHA-256 of the token the request came with.
    token_hash: [u8; 32],
}

impl std::fmt::Debug for CurrentDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurrentDevice")
            .field("device", &self.device.public_id)
            .finish_non_exhaustive()
    }
}

impl FromRequestParts<AppState> for CurrentDevice {
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut Parts,
        _: &AppState,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(
            parts
                .extensions
                .get::<Self>()
                .cloned()
                .ok_or_else(AppError::unauthenticated),
        )
    }
}

fn bearer(req: &Request) -> Option<Zeroizing<String>> {
    let v = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = v.strip_prefix("Bearer ")?.trim();
    (token.len() == 43).then(|| Zeroizing::new(token.to_owned()))
}

/// Checks the device token and the per-device limit, and inserts
/// [`CurrentDevice`]. A missing, malformed or unknown token is
/// `401 unauthenticated`, the same for every cause. Tokens that match no
/// device are counted per client address; past the limit the address is
/// answered `429` without a lookup.
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize(state: &AppState, req: &mut Request) -> Result<(), Box<Response>> {
    let Some(token) = bearer(req) else {
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    let ip = super::extract::request_client_ip(req, state).await;
    let failures = state.throttle().policies.device_token_failures_ip;
    if let Err(r) =
        state
            .throttle()
            .check_ip(Scope::DeviceTokenIp, ip, failures, state.clock().now())
    {
        return Err(Box::new(rate_limited(r).into_response()));
    }
    let hash = hash_token(&token);
    let device = state
        .db()
        .call(move |c| pp::device_by_token(c, &hash))
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    let Some(device) = device else {
        state
            .throttle()
            .count_ip(Scope::DeviceTokenIp, ip, failures, state.clock().now());
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    let limit = state.throttle().policies.device_requests;
    if let Err(r) = state.throttle().hit(
        Scope::DeviceRequests,
        &device.public_id,
        limit,
        state.clock().now(),
    ) {
        return Err(Box::new(rate_limited(r).into_response()));
    }
    req.extensions_mut().insert(CurrentDevice {
        device,
        token_hash: hash,
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Link requests (the app)
// ---------------------------------------------------------------------------

/// What the app says about itself. Fields this server does not know are
/// ignored, so a newer app can send more.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequestInput {
    /// The computer's name (at most 64 characters).
    pub device_name: String,
    /// The operating system, such as `Windows 11` (at most 64 characters).
    pub platform: String,
    /// The app version (at most 32 characters).
    pub app_version: String,
}

/// A new link request, for the app.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequestCreated {
    /// The request id.
    pub request_id: String,
    /// Secret: send it back when polling. Shown only here.
    #[schema(value_type = String)]
    pub poll_token: IssuedSecret,
    /// The code to show (`XXX-XXX`); the person types it in the browser. The
    /// browser is never told it.
    pub code: String,
    /// When the request (and the code) stop working, by the server's clock.
    /// For display: the app's own clock may differ.
    pub expires_at: i64,
    /// How many seconds from now the request stops working. The app counts
    /// this with its own steady clock, so a computer clock that is wrong
    /// does not end the wait too early or too late.
    pub expires_in_seconds: i64,
    /// The page to open in the system browser, below the server address.
    pub link_path: String,
    /// How often to poll (seconds).
    pub poll_seconds: i64,
}

async fn create_link_request(
    state: &AppState,
    ip: std::net::IpAddr,
    kind: LinkKind,
    device_id: Option<i64>,
    name: String,
    platform: String,
    app_version: String,
) -> ApiResult<LinkRequestCreated> {
    let poll = Token::generate()?;
    let public_id = new_public_id()?;
    let now = state.clock().now();
    let poll_hash = poll.hash;
    let pid = public_id.clone();
    let ip_text = ip.to_string();
    let expires_at = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let expires_at = pp::insert_link_request(
                &tx,
                &NewLinkRequest {
                    public_id: &pid,
                    poll_hash: &poll_hash,
                    kind,
                    device_id,
                    name: &name,
                    platform: &platform,
                    app_version: &app_version,
                    client_ip: Some(&ip_text),
                },
                now,
            )?;
            tx.commit()?;
            Ok(expires_at)
        })
        .await?;
    Ok(LinkRequestCreated {
        code: link_code(state, &poll_hash),
        request_id: public_id.clone(),
        poll_token: IssuedSecret::new(&poll.value),
        expires_at,
        expires_in_seconds: expires_at.saturating_sub(now).max(0),
        link_path: format!("{LINK_PAGE}?request={public_id}"),
        poll_seconds: POLL_SECONDS,
    })
}

/// Ask to link this desktop app (decision 18). Anyone may ask; nothing is
/// linked until a signed-in person approves it in the browser within 10
/// minutes by typing the code this app shows. Limited per client address.
#[utoipa::path(
    post,
    path = "/device-links",
    tag = "devices",
    request_body = LinkRequestInput,
    responses(
        (status = 201, description = "Open `linkPath` in the system browser, show `code`, then poll", body = LinkRequestCreated),
        (status = 422, description = "`validation_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(body): ApiJson<LinkRequestInput>,
) -> ApiResult<(StatusCode, Json<LinkRequestCreated>)> {
    let limit = state.throttle().policies.device_link_ip;
    state
        .throttle()
        .hit_ip(Scope::DeviceLinkIp, ip, limit, state.clock().now())
        .map_err(rate_limited)?;
    let mut fields = Vec::new();
    let name = check_text(&mut fields, "deviceName", &body.device_name, 64);
    let platform = check_text(&mut fields, "platform", &body.platform, 64);
    let version = check_text(&mut fields, "appVersion", &body.app_version, 32);
    if !fields.is_empty() {
        return Err(AppError::validation(fields));
    }
    let created =
        create_link_request(&state, ip, LinkKind::Link, None, name, platform, version).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// The app's poll.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PollInput {
    /// The poll token from `POST /device-links`.
    #[schema(value_type = String)]
    pub poll_token: crate::settings::SecretString,
}

/// Where a link request stands, for the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PollStatus {
    /// Nobody answered in the browser yet: poll again.
    Waiting,
    /// Cancelled in the browser.
    Denied,
    /// Too late, or already used: start again.
    Expired,
    /// Linked (or signed in again): `deviceToken` is here, once.
    Linked,
}

/// The person a linked app belongs to.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceOwner {
    /// Name.
    pub name: String,
    /// Address.
    pub email: String,
}

/// The answer to a poll.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PollResponse {
    /// Where it stands.
    pub status: PollStatus,
    /// `linked` only: the device token, handed out once. Keep it secret; send
    /// it as `Authorization: Bearer <token>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub device_token: Option<IssuedSecret>,
    /// `linked` only: the device id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// `linked` only: who the app is linked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<DeviceOwner>,
    /// How often to check in (seconds).
    pub check_in_seconds: i64,
    /// How long the app works without reaching the server (seconds).
    pub offline_limit_seconds: i64,
}

impl PollResponse {
    fn of(status: PollStatus) -> Self {
        Self {
            status,
            device_token: None,
            device_id: None,
            person: None,
            check_in_seconds: CHECK_IN_SECONDS,
            offline_limit_seconds: OFFLINE_LIMIT_SECONDS,
        }
    }
}

/// Poll a link request. The first poll after the person approved it creates
/// the device (or, signing in again, replaces its token) and returns the
/// device token; the request can never be used again after that. A wrong poll
/// token reads like an unknown request (`404`). Limited per client address.
/// Recorded as `device.linked` or `device.signed_in_again`.
#[utoipa::path(
    post,
    path = "/device-links/{requestId}/poll",
    tag = "devices",
    params(("requestId" = String, Path, description = "From `POST /device-links`")),
    request_body = PollInput,
    responses(
        (status = 200, description = "Where it stands", body = PollResponse),
        (status = 404, description = "`not_found`: no such request, or the wrong poll token", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn poll(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(request_id): Path<String>,
    ApiJson(body): ApiJson<PollInput>,
) -> ApiResult<Json<PollResponse>> {
    let now = state.clock().now();
    let limit = state.throttle().policies.device_poll_ip;
    state
        .throttle()
        .hit_ip(Scope::DevicePollIp, ip, limit, now)
        .map_err(rate_limited)?;
    let presented = hash_token(body.poll_token.expose());
    // Most polls find the request still waiting: read it without the write
    // lock, and take that lock only when there is something to collect.
    let rid = request_id.clone();
    let seen = state
        .db()
        .call(move |c| pp::link_request(c, &rid))
        .await?
        .filter(|r| ct_eq(&r.poll_hash, &presented))
        .ok_or_else(not_found)?;
    let status = poll_status(&seen, now);
    if status != PollStatus::Linked {
        return Ok(Json(PollResponse::of(status)));
    }
    let device_token = Token::generate()?;
    let device_public_id = new_public_id()?;
    let token_hash = device_token.hash;
    let ip = ip.to_string();
    let answer = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Read again under the lock: a concurrent poll may have collected it.
            let Some(r) = pp::link_request(&tx, &request_id)? else {
                return Ok(Err(not_found()));
            };
            if !ct_eq(&r.poll_hash, &presented) {
                return Ok(Err(not_found()));
            }
            let status = poll_status(&r, now);
            if status != PollStatus::Linked {
                return Ok(Ok((PollResponse::of(status), None)));
            }
            // The person who approved must still be able to sign in.
            let Some(person) = r
                .decided_by
                .map(|id| pp::usable_person(&tx, id))
                .transpose()?
                .flatten()
            else {
                return Ok(Ok((PollResponse::of(PollStatus::Denied), None)));
            };
            if !pp::collect_link_request(&tx, r.id)? {
                return Ok(Ok((PollResponse::of(PollStatus::Expired), None)));
            }
            let Some((device_id, action)) =
                issue_device(&tx, &r, person.id, &device_public_id, &token_hash, now)?
            else {
                // Nothing linked (the device was unlinked meanwhile): the
                // request is used up and refused, so the browser page and the
                // app both say `denied`.
                pp::refuse_collected_link_request(&tx, r.id)?;
                tx.commit()?;
                return Ok(Ok((PollResponse::of(PollStatus::Denied), None)));
            };
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(person.id),
                    actor: &person.email,
                    action,
                    client_ip: Some(&ip),
                    details: serde_json::json!({
                        "device": r.name,
                        "deviceId": device_id,
                        "platform": r.platform,
                        "appVersion": r.app_version,
                        "target": person.email,
                        "targetId": person.public_id,
                    }),
                },
                now,
            )?;
            tx.commit()?;
            let mut res = PollResponse::of(PollStatus::Linked);
            res.device_id = Some(device_id);
            res.person = Some(DeviceOwner {
                name: person.name,
                email: person.email,
            });
            Ok(Ok((res, Some(()))))
        })
        .await??;
    let (mut res, issued) = answer;
    if issued.is_some() {
        res.device_token = Some(IssuedSecret::new(&device_token.value));
    }
    Ok(Json(res))
}

/// What a poll of `r` answers at `now` (`Linked` meaning "ready to collect").
fn poll_status(r: &pp::LinkRequest, now: i64) -> PollStatus {
    match r.state {
        LinkState::Collected => PollStatus::Expired,
        LinkState::Denied => PollStatus::Denied,
        _ if r.expires_at <= now => PollStatus::Expired,
        LinkState::Waiting => PollStatus::Waiting,
        LinkState::Approved => PollStatus::Linked,
    }
}

/// Inside the poll's transaction, after the request was collected: a sign-in
/// request renews its device's token (only for the device's own person); a
/// link request creates the device. Returns the device's public id and the
/// audit action, or `None` when the device cannot be signed in again.
fn issue_device(
    tx: &wemailit_sql::Conn,
    r: &pp::LinkRequest,
    person_id: i64,
    new_public_id: &str,
    token_hash: &[u8; 32],
    now: i64,
) -> anyhow::Result<Option<(String, &'static str)>> {
    if r.kind == LinkKind::SignIn {
        let Some(device_id) = r.device_id else {
            return Ok(None);
        };
        if r.device_user_id != Some(person_id)
            || !pp::renew_device_token(tx, device_id, token_hash, now)?
        {
            return Ok(None);
        }
        let public: String = tx.query_row(
            "SELECT public_id FROM devices WHERE id = ?1",
            wemailit_sql::params![device_id],
            |row| row.get(0),
        )?;
        return Ok(Some((public, "device.signed_in_again")));
    }
    pp::insert_device(
        tx,
        &NewDevice {
            public_id: new_public_id,
            user_id: person_id,
            token_hash,
            name: &r.name,
            platform: &r.platform,
            app_version: &r.app_version,
        },
        now,
    )?;
    Ok(Some((new_public_id.to_owned(), "device.linked")))
}

// ---------------------------------------------------------------------------
// Link requests (the browser)
// ---------------------------------------------------------------------------

/// Where a link request stands, for the browser page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkRequestState {
    /// Waiting for Link This App or Cancel.
    Waiting,
    /// Approved; the app collects it at its next poll.
    Approved,
    /// Cancelled.
    Denied,
    /// The app is linked.
    Linked,
    /// Too late.
    Expired,
}

/// Link or sign in again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkRequestKind {
    /// Link a standalone app.
    Link,
    /// Sign a linked app in again.
    SignIn,
}

/// The browser page "Link This Desktop App?".
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequestView {
    /// The request id.
    pub request_id: String,
    /// Link or sign in again.
    pub kind: LinkRequestKind,
    /// The computer's name as the app sent it.
    pub device_name: String,
    /// Its platform.
    pub platform: String,
    /// Its app version.
    pub app_version: String,
    /// When it stops working.
    pub expires_at: i64,
    /// Where it stands.
    pub state: LinkRequestState,
}

fn throttle_lookup(state: &AppState, current: &CurrentSession) -> ApiResult<()> {
    let limit = state.throttle().policies.device_link_lookup;
    state
        .throttle()
        .hit(
            Scope::DeviceLinkLookup,
            &current.session.user.public_id,
            limit,
            state.clock().now(),
        )
        .map_err(rate_limited)
}

fn refuse_recovery(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "Sign in normally to link a desktop app.",
        ));
    }
    Ok(())
}

/// The request if this person may see it: any signed-in person for a new
/// link, only the device's own person for signing in again.
fn visible(r: Option<pp::LinkRequest>, user_id: i64) -> Option<pp::LinkRequest> {
    r.filter(|r| r.kind == LinkKind::Link || r.device_user_id == Some(user_id))
}

fn request_view(r: &pp::LinkRequest, now: i64) -> LinkRequestView {
    LinkRequestView {
        request_id: r.public_id.clone(),
        kind: match r.kind {
            LinkKind::Link => LinkRequestKind::Link,
            LinkKind::SignIn => LinkRequestKind::SignIn,
        },
        device_name: r.name.clone(),
        platform: r.platform.clone(),
        app_version: r.app_version.clone(),
        expires_at: r.expires_at,
        // As the app's poll sees it: approved but not collected in time is
        // expired (nothing was linked); a collected request that linked
        // nothing was turned into `denied` when it was collected.
        state: match r.state {
            LinkState::Collected => LinkRequestState::Linked,
            LinkState::Denied => LinkRequestState::Denied,
            LinkState::Approved | LinkState::Waiting if r.expires_at <= now => {
                LinkRequestState::Expired
            }
            LinkState::Approved => LinkRequestState::Approved,
            LinkState::Waiting => LinkRequestState::Waiting,
        },
    }
}

/// The browser page "Link This Desktop App?": the computer as the app
/// described it. The code is never answered here: the person types the one
/// their app shows. Signing in again is shown only to that device's person;
/// for anyone else it reads like an unknown request.
#[utoipa::path(
    get,
    path = "/device-links/{requestId}",
    tag = "devices",
    security(("session" = [])),
    params(("requestId" = String, Path, description = "From the page address")),
    responses(
        (status = 200, description = "The request", body = LinkRequestView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: the recovery sign-in", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn get_request(
    State(state): State<AppState>,
    current: CurrentSession,
    Path(request_id): Path<String>,
) -> ApiResult<Json<LinkRequestView>> {
    refuse_recovery(&current)?;
    throttle_lookup(&state, &current)?;
    let now = state.clock().now();
    let user_id = current.session.user.id;
    let r = state
        .db()
        .call(move |c| pp::link_request(c, &request_id))
        .await?;
    let r = visible(r, user_id).ok_or_else(not_found)?;
    Ok(Json(request_view(&r, now)))
}

/// The signed-in person can still act, read again inside the transaction:
/// not blocked, not provisional, and this session still exists. Block Person
/// commits between the session guard and this transaction otherwise unseen.
fn still_signed_in(tx: &wemailit_sql::Conn, current: &CurrentSession) -> anyhow::Result<bool> {
    if pp::usable_person(tx, current.session.user.id)?.is_none() {
        return Ok(false);
    }
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE token_hash = ?1 AND user_id = ?2)",
        wemailit_sql::params![&current.token_hash[..], current.session.user.id],
        |row| row.get(0),
    )?)
}

const WRONG_CODE: &str = "That code does not match the one in your app.";

/// What a wrong code did, decided inside the approval transaction.
enum CodeRefusal {
    /// Counted; the request still waits.
    Wrong,
    /// The last allowed wrong code: the request is cancelled.
    Cancelled,
}

/// Counts a wrong code for request `r` inside the approval transaction and
/// records it (never the code): `device.link_wrong_code` with the count so far,
/// or, for the fifth, which cancels the request,
/// `device.link_cancelled_wrong_codes`.
fn record_wrong_code(
    tx: &wemailit_sql::Conn,
    r: &pp::LinkRequest,
    user: &crate::store::User,
    ip: &str,
    now: i64,
) -> anyhow::Result<CodeRefusal> {
    // The caller checked that the request waits, in this transaction.
    let counted = pp::record_wrong_code(tx, r.id, MAX_WRONG_CODES, now)?.unwrap_or(pp::WrongCode {
        count: 0,
        cancelled: false,
    });
    store::audit(
        tx,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action: if counted.cancelled {
                "device.link_cancelled_wrong_codes"
            } else {
                "device.link_wrong_code"
            },
            client_ip: Some(ip),
            details: serde_json::json!({
                "device": r.name,
                "kind": if r.kind == LinkKind::SignIn { "sign_in" } else { "link" },
                "wrongCodes": counted.count,
                "target": user.email,
                "targetId": user.public_id,
            }),
        },
        now,
    )?;
    Ok(if counted.cancelled {
        CodeRefusal::Cancelled
    } else {
        CodeRefusal::Wrong
    })
}

/// Link This App (with the code the person typed, already normalised) or
/// Cancel (`typed_code` is `None`).
async fn decide(
    state: AppState,
    ip: std::net::IpAddr,
    current: CurrentSession,
    request_id: String,
    typed_code: Option<String>,
) -> ApiResult<Json<LinkRequestView>> {
    refuse_recovery(&current)?;
    throttle_lookup(&state, &current)?;
    let approve = typed_code.is_some();
    let wrong_limit = state.throttle().policies.device_wrong_codes;
    if approve {
        state
            .throttle()
            .check(
                Scope::DeviceWrongCodes,
                &current.session.user.public_id,
                wrong_limit,
                state.clock().now(),
            )
            .map_err(rate_limited)?;
    }
    let now = state.clock().now();
    let ip = ip.to_string();
    let st = state.clone();
    let cur = current.clone();
    let r = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !still_signed_in(&tx, &cur)? {
                return Ok(Err(Err(AppError::unauthenticated())));
            }
            let user = &cur.session.user;
            let Some(r) = visible(pp::link_request(&tx, &request_id)?, user.id) else {
                return Ok(Err(Err(not_found())));
            };
            if r.state != LinkState::Waiting || r.expires_at <= now {
                return Ok(Err(Err(conflict(
                    "This request is no longer waiting. Start again in the desktop app.",
                ))));
            }
            if let Some(typed) = typed_code.as_deref() {
                if !code_matches(&st, &r, typed) {
                    let refusal = record_wrong_code(&tx, &r, user, &ip, now)?;
                    tx.commit()?;
                    return Ok(Err(Ok(refusal)));
                }
            }
            if !pp::decide_link_request(&tx, r.id, approve, user.id, now)? {
                return Ok(Err(Err(conflict(
                    "This request is no longer waiting. Start again in the desktop app.",
                ))));
            }
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(user.id),
                    actor: &user.email,
                    action: if approve {
                        "device.link_approved"
                    } else {
                        "device.link_cancelled"
                    },
                    client_ip: Some(&ip),
                    details: serde_json::json!({
                        "device": r.name,
                        "platform": r.platform,
                        "kind": if r.kind == LinkKind::SignIn { "sign_in" } else { "link" },
                        "target": user.email,
                        "targetId": user.public_id,
                    }),
                },
                now,
            )?;
            let r = pp::link_request(&tx, &r.public_id)?;
            tx.commit()?;
            Ok(Ok(r))
        })
        .await?;
    let r = match r {
        Ok(r) => r.ok_or_else(not_found)?,
        Err(Err(e)) => return Err(e),
        Err(Ok(refusal)) => {
            state.throttle().count_n(
                Scope::DeviceWrongCodes,
                &current.session.user.public_id,
                wrong_limit,
                1,
                state.clock().now(),
            );
            return Err(match refusal {
                CodeRefusal::Wrong => {
                    AppError::validation(vec![field("code", "wrong_code", WRONG_CODE)])
                }
                CodeRefusal::Cancelled => conflict(&format!(
                    "{WRONG_CODE} This request is cancelled. Start again in the desktop app."
                )),
            });
        }
    };
    Ok(Json(request_view(&r, now)))
}

/// Link This App: the code the person typed from their desktop app.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApproveInput {
    /// The code the desktop app shows (`XXX-XXX`; case, spaces and the dash
    /// do not matter). A missing code is `required` (`422`), like an empty one.
    #[serde(default)]
    #[schema(value_type = String)]
    pub code: crate::settings::SecretString,
}

/// Link This App: approve the request for the signed-in person, with the code
/// their desktop app shows, typed in the browser (the browser never shows
/// it). The server derives the code again inside the transaction and compares
/// it in constant time. A wrong code is `422` (`code`/`wrong_code`) and
/// counted; the fifth wrong code cancels the request (`409`; the app's poll
/// says `denied`). Wrong codes are also limited per person. The app collects
/// its device token at its next poll. Only while waiting and within 10
/// minutes; once. Recorded as `device.link_approved`, and a cancellation by
/// wrong codes as `device.link_cancelled_wrong_codes`.
#[utoipa::path(
    post,
    path = "/device-links/{requestId}/approve",
    tag = "devices",
    security(("session" = [], "csrf" = [])),
    params(("requestId" = String, Path, description = "From the page address")),
    request_body = ApproveInput,
    responses(
        (status = 200, description = "Approved", body = LinkRequestView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: no longer waiting, expired, or cancelled by the fifth wrong code", body = ApiError),
        (status = 422, description = "`validation_failed`: `code` is `required`, `invalid` or `wrong_code`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn approve(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(request_id): Path<String>,
    ApiJson(body): ApiJson<ApproveInput>,
) -> ApiResult<Json<LinkRequestView>> {
    let typed = normalize_code(body.code.expose());
    if typed.is_empty() {
        return Err(AppError::validation(vec![field(
            "code",
            "required",
            "Enter the code your desktop app shows.",
        )]));
    }
    if typed.len() != 6 {
        return Err(AppError::validation(vec![field(
            "code",
            "invalid",
            "The code has 6 letters and digits, like ABC-123.",
        )]));
    }
    decide(state, ip, current, request_id, Some(typed)).await
}

/// Cancel: refuse the request. The app is told `denied`. Recorded as
/// `device.link_cancelled`.
#[utoipa::path(
    post,
    path = "/device-links/{requestId}/deny",
    tag = "devices",
    security(("session" = [], "csrf" = [])),
    params(("requestId" = String, Path, description = "From the page address")),
    responses(
        (status = 200, description = "Cancelled", body = LinkRequestView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: no longer waiting, or expired", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn deny(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(request_id): Path<String>,
) -> ApiResult<Json<LinkRequestView>> {
    decide(state, ip, current, request_id, None).await
}

// ---------------------------------------------------------------------------
// The linked app
// ---------------------------------------------------------------------------

/// A check-in: what the app says about itself. Read best effort, after the
/// device's verdict is decided: a detail that is missing, empty, of the wrong
/// type or with control characters is ignored (the stored value is kept), a
/// text too long is shortened and a count out of range is clamped, and the
/// answer says so in `adjustedDetails`. Unknown fields are ignored. A body
/// that is not a JSON object is ignored as a whole. Nothing here can stop the
/// app from being told `locked` or `unlinked`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckInInput {
    /// The computer's name now (at most 64 characters; longer is shortened).
    pub device_name: Option<String>,
    /// The operating system now (at most 64 characters; longer is shortened).
    pub platform: Option<String>,
    /// The app version now (at most 32 characters; longer is shortened).
    pub app_version: Option<String>,
    /// How many mail accounts the app has (never which). 0 to 1000; outside
    /// that, clamped.
    pub mail_accounts: Option<i64>,
}

/// What the server did with a detail the app reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DetailAdjustment {
    /// Too long: stored shortened.
    Shortened,
    /// Out of range: stored clamped.
    Clamped,
    /// Missing, empty, of the wrong type or with control characters: not
    /// stored (the stored value is kept).
    Ignored,
}

/// A detail of the check-in that was not stored as sent.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdjustedDetail {
    /// `deviceName`, `platform`, `appVersion`, `mailAccounts`, or `body` when
    /// the body was not a JSON object.
    pub field: String,
    /// What was done.
    pub adjustment: DetailAdjustment,
}

fn adjusted(field: &str, adjustment: DetailAdjustment) -> AdjustedDetail {
    AdjustedDetail {
        field: field.to_owned(),
        adjustment,
    }
}

/// One text detail, best effort (see [`CheckInInput`]).
fn text_detail(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    max: usize,
    notes: &mut Vec<AdjustedDetail>,
) -> Option<String> {
    let text = obj
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim);
    match text {
        Some(t) if !t.is_empty() && !t.chars().any(char::is_control) => {
            if t.chars().count() > max {
                notes.push(adjusted(key, DetailAdjustment::Shortened));
                Some(
                    t.chars()
                        .take(max)
                        .collect::<String>()
                        .trim_end()
                        .to_owned(),
                )
            } else {
                Some(t.to_owned())
            }
        }
        _ => {
            notes.push(adjusted(key, DetailAdjustment::Ignored));
            None
        }
    }
}

/// Reads what the app reported at check-in, best effort: never refuses.
fn read_check_in(body: &[u8]) -> (CheckIn, Vec<AdjustedDetail>) {
    let mut notes = Vec::new();
    let value: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    let Some(obj) = value.as_ref().and_then(serde_json::Value::as_object) else {
        notes.push(adjusted("body", DetailAdjustment::Ignored));
        return (CheckIn::default(), notes);
    };
    let name = text_detail(obj, "deviceName", 64, &mut notes);
    let platform = text_detail(obj, "platform", 64, &mut notes);
    let app_version = text_detail(obj, "appVersion", 32, &mut notes);
    let count = obj.get("mailAccounts");
    let mail_accounts = match (
        count.and_then(serde_json::Value::as_i64),
        count.and_then(serde_json::Value::as_u64),
    ) {
        (Some(n), _) if (0..=MAX_MAIL_ACCOUNTS).contains(&n) => Some(n),
        (Some(n), _) => {
            notes.push(adjusted("mailAccounts", DetailAdjustment::Clamped));
            Some(n.clamp(0, MAX_MAIL_ACCOUNTS))
        }
        // Larger than any i64.
        (None, Some(_)) => {
            notes.push(adjusted("mailAccounts", DetailAdjustment::Clamped));
            Some(MAX_MAIL_ACCOUNTS)
        }
        (None, None) => {
            notes.push(adjusted("mailAccounts", DetailAdjustment::Ignored));
            None
        }
    };
    (
        CheckIn {
            name,
            platform,
            app_version,
            mail_accounts,
        },
        notes,
    )
}

/// The most mail accounts a check-in can report.
const MAX_MAIL_ACCOUNTS: i64 = 1000;

/// What the app must do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckInStatus {
    /// Keep working.
    Active,
    /// Show the lock screen; the mail stays on the computer, locked (see
    /// `reason`).
    Locked,
    /// Return to standalone use with the mail and mail accounts; forget the
    /// server and the device token.
    Unlinked,
}

/// Why the app is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LockReason {
    /// An administrator locked this app.
    Administrator,
    /// The person's WeMailIt sign-in is blocked.
    PersonBlocked,
    /// The person was allowed to sign in again: Sign In Again in the app
    /// (`POST /device/sign-in-requests`).
    SignInRequired,
}

/// The answer to a check-in.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckInResponse {
    /// What to do.
    pub status: CheckInStatus,
    /// `locked` only: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<LockReason>,
    /// The device id.
    pub device_id: String,
    /// Who the app is linked for. Not given to an unlinked app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<DeviceOwner>,
    /// `locked` only: an administrator address the lock screen can show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub administrator_contact: Option<String>,
    /// The server's clock, for the offline countdown.
    pub server_time: i64,
    /// Check in again after this many seconds.
    pub check_in_seconds: i64,
    /// Lock after this many seconds without reaching the server.
    pub offline_limit_seconds: i64,
    /// Start counting down this many seconds before that limit.
    pub offline_warning_seconds: i64,
    /// Details of the check-in that were not stored as sent (shortened,
    /// clamped or ignored). Left out when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adjusted_details: Vec<AdjustedDetail>,
}

/// Check in (at start and every 5 minutes): report the app's name, platform,
/// version and how many mail accounts it has, and learn whether it may keep
/// working. Lock, Unlink and Block apply here, at the next check-in. The
/// verdict depends only on the device token: the reported details are read
/// best effort and never refuse a check-in (see `CheckInInput`;
/// `adjustedDetails` says what was not stored as sent). Only an active app's
/// name, platform, version and account count are stored; a locked, blocked or
/// unlinking app's report is not (it cannot rename itself). An unlinked app is
/// told `unlinked` again whenever it asks, and nothing more about its person.
/// Recorded as `device.checked_in_after_lock` (the first check-in after a
/// lock) and `device.unlink_delivered`.
#[utoipa::path(
    post,
    path = "/device/check-in",
    tag = "devices",
    security(("device" = [])),
    request_body = CheckInInput,
    responses(
        (status = 200, description = "What to do", body = CheckInResponse),
        (status = 401, description = "`unauthenticated`: no, or an unknown, device token", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn check_in(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentDevice,
    body: axum::body::Bytes,
) -> ApiResult<Json<CheckInResponse>> {
    let (c_in, adjusted_details) = read_check_in(&body);
    let now = state.clock().now();
    let ip = ip.to_string();
    let token_hash = current.token_hash;
    let res = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Read again inside the transaction: a lock or block a moment ago counts.
            let Some(d) = pp::device_by_token(&tx, &token_hash)? else {
                return Ok(Err(AppError::unauthenticated()));
            };
            let out = pp::check_in(&tx, &d, &c_in, now)?;
            let action = if out.unlink_completed {
                Some("device.unlink_delivered")
            } else if out.first_after_lock {
                Some("device.checked_in_after_lock")
            } else {
                None
            };
            if let Some(action) = action {
                store::audit(
                    &tx,
                    &NewAudit {
                        actor_user_id: None,
                        actor: "system",
                        action,
                        client_ip: Some(&ip),
                        details: serde_json::json!({
                            "device": d.name,
                            "deviceId": d.public_id,
                            "target": d.person_email,
                            "targetId": d.person_id,
                        }),
                    },
                    now,
                )?;
            }
            let (status, reason) = match out.verdict {
                DeviceVerdict::Active => (CheckInStatus::Active, None),
                DeviceVerdict::Unlinked => (CheckInStatus::Unlinked, None),
                DeviceVerdict::LockedByAdministrator => {
                    (CheckInStatus::Locked, Some(LockReason::Administrator))
                }
                DeviceVerdict::PersonBlocked => {
                    (CheckInStatus::Locked, Some(LockReason::PersonBlocked))
                }
                DeviceVerdict::SignInRequired => {
                    (CheckInStatus::Locked, Some(LockReason::SignInRequired))
                }
            };
            let administrator_contact = if status == CheckInStatus::Locked {
                pp::administrator_contact(&tx, &d, out.verdict)?
            } else {
                None
            };
            tx.commit()?;
            Ok(Ok(CheckInResponse {
                status,
                reason,
                device_id: d.public_id,
                person: (status != CheckInStatus::Unlinked).then_some(DeviceOwner {
                    name: d.person_name,
                    email: d.person_email,
                }),
                administrator_contact,
                server_time: now,
                check_in_seconds: CHECK_IN_SECONDS,
                offline_limit_seconds: OFFLINE_LIMIT_SECONDS,
                offline_warning_seconds: OFFLINE_WARNING_SECONDS,
                adjusted_details,
            }))
        })
        .await??;
    Ok(Json(res))
}

/// Sign In Again (after the person was blocked and allowed again): starts the
/// browser flow of `POST /device-links` for this device. Only the device's
/// person can approve it; collecting it replaces the device token. Refused
/// for an unlinked app, one that unlinks at its next check-in, and one that
/// does not need to sign in again. Shares the per-address limit of
/// `POST /device-links`.
#[utoipa::path(
    post,
    path = "/device/sign-in-requests",
    tag = "devices",
    security(("device" = [])),
    responses(
        (status = 201, description = "Open `linkPath` in the system browser, show `code`, then poll", body = LinkRequestCreated),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 409, description = "`conflict`: unlinked, unlinking, or no sign-in needed", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn sign_in_request(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentDevice,
) -> ApiResult<(StatusCode, Json<LinkRequestCreated>)> {
    let d = current.device;
    if d.unlinked_at.is_some() || d.unlink_requested_at.is_some() {
        return Err(conflict("This app is unlinked."));
    }
    // Only an app told `sign_in_required` (or `person_blocked`, which sets it)
    // signs in again: otherwise this would be a second way to change a
    // device's token.
    if !d.sign_in_required {
        return Err(conflict("This app does not need to sign in again."));
    }
    let limit = state.throttle().policies.device_link_ip;
    state
        .throttle()
        .hit_ip(Scope::DeviceLinkIp, ip, limit, state.clock().now())
        .map_err(rate_limited)?;
    let created = create_link_request(
        &state,
        ip,
        LinkKind::SignIn,
        Some(d.id),
        d.name,
        d.platform,
        d.app_version,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

// ---------------------------------------------------------------------------
// The person's own list
// ---------------------------------------------------------------------------

/// One of your linked desktop apps.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnDeviceView {
    /// Device id.
    pub id: String,
    /// Computer name.
    pub name: String,
    /// Operating system.
    pub platform: String,
    /// App version.
    pub app_version: String,
    /// When it was linked.
    pub linked_at: i64,
    /// Last check-in.
    pub last_check_in_at: Option<i64>,
    /// Where it stands.
    pub status: DeviceStatus,
}

/// `GET /account/devices`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnDevicesResponse {
    /// Your linked desktop apps.
    pub devices: Vec<OwnDeviceView>,
}

/// Your linked desktop apps (Settings · Linked Devices), read-only: only an
/// administrator can lock or unlink a device (decision 19).
#[utoipa::path(
    get,
    path = "/account/devices",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "Your linked desktop apps", body = OwnDevicesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn own_devices(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<OwnDevicesResponse>> {
    let now = state.clock().now();
    let user_id = current.session.user.id;
    let list = state
        .db()
        .call(move |c| pp::person_devices(c, user_id))
        .await?;
    Ok(Json(OwnDevicesResponse {
        devices: list
            .iter()
            .map(|d| OwnDeviceView {
                id: d.public_id.clone(),
                name: d.name.clone(),
                platform: d.platform.clone(),
                app_version: d.app_version.clone(),
                linked_at: d.linked_at,
                last_check_in_at: d.last_check_in_at,
                status: device_status(d, now),
            })
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_redacted_in_debug_and_plain_in_json() {
        let secret = "s3cr3t-poll-token-value-0123456789abcdefghi";
        let created = LinkRequestCreated {
            request_id: "r1".to_owned(),
            poll_token: IssuedSecret::new(secret),
            code: "ACD-EFG".to_owned(),
            expires_at: 1,
            expires_in_seconds: 600,
            link_path: "/link-device?request=r1".to_owned(),
            poll_seconds: POLL_SECONDS,
        };
        let mut polled = PollResponse::of(PollStatus::Linked);
        polled.device_token = Some(IssuedSecret::new(secret));
        let input: PollInput =
            serde_json::from_value(serde_json::json!({ "pollToken": secret })).unwrap();
        let approve: ApproveInput =
            serde_json::from_value(serde_json::json!({ "code": "ACD-EFG" })).unwrap();
        for debug in [
            format!("{created:?}"),
            format!("{polled:?}"),
            format!("{input:?}"),
        ] {
            assert!(!debug.contains(secret), "{debug}");
            assert!(debug.contains("[redacted]"), "{debug}");
        }
        assert!(!format!("{approve:?}").contains("ACD-EFG"));
        assert_eq!(serde_json::to_value(&created).unwrap()["pollToken"], secret);
        assert_eq!(
            serde_json::to_value(&polled).unwrap()["deviceToken"],
            secret
        );
    }

    #[test]
    fn typed_codes_ignore_case_spaces_and_the_dash() {
        assert_eq!(normalize_code(" acd-efg "), "ACDEFG");
        assert_eq!(normalize_code("ACDEFG"), "ACDEFG");
        assert_eq!(normalize_code("a c d e f g"), "ACDEFG");
        assert_eq!(normalize_code("--"), "");
    }
}
