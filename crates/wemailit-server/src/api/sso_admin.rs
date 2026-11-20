//! Administration · Single Sign-On: each provider (read-only, never its client
//! secret) and the people who sign in with it, and re-linking people whose link
//! was removed when the provider's issuer or client id changed.
//!
//! # Re-link
//!
//! People are matched to single sign-on by the provider's (issuer, client id,
//! subject), never by email. When an administrator changes the issuer or client
//! id, every link of that provider is removed and those people cannot sign in
//! with single sign-on. Here an administrator allows one of them to re-link
//! ([`allow_relink`], after a fresh "Confirm It Is You"): the server records a
//! permission (person, provider, the provider's current issuer and client id,
//! who allowed it) that lasts [`store::RELINK_SECONDS`] and works once. The next
//! single sign-on through that provider whose ID token is fully valid, matches no
//! link, and carries that person's email address in the `email` claim (whatever
//! claim the provider is set to read) with `email_verified` exactly `true` links
//! the token's subject to the person (see [`super::oidc`]); with a second step,
//! only once that is done.
//!
//! Only people created by single sign-on whose link to this provider was removed,
//! without a WeMailIt password, not disabled and linked to no provider can be
//! allowed; administrators only while "Allow Administrators" is on (checked again
//! when it is used). Not from the recovery sign-in. A change of the provider's
//! issuer, client id or email claim, removing the provider, disabling the person
//! or the person being linked anywhere withdraws the permission. Allowing,
//! cancelling and using a permission are recorded in the audit log
//! (`sso.relink_allowed`, one entry for the bulk action; `sso.relink_cancelled`,
//! `sso.relinked`).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use rusqlite::Connection;
use serde::Serialize;
use utoipa::ToSchema;

use super::admin::audit_admin;
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::ClientIp;
use crate::settings::{NewPeoplePolicy, SsoProviderType};
use crate::store::{self, RelinkRefused, Role, StoredProvider};
use crate::AppState;

/// Whether a person can sign in with a provider now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SsoLinkStatus {
    /// Linked: they sign in as usual.
    Linked,
    /// Not linked: they cannot sign in with this provider.
    NotLinked,
    /// Not linked, but allowed to re-link (once, until `relinkExpiresAt`).
    RelinkAllowed,
}

/// Why "Allow Re-Link" is not offered for a person who is not linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelinkBlock {
    /// An administrator, and "Allow Administrators" is off.
    Administrator,
    /// They have a WeMailIt password: they sign in with it.
    Password,
}

/// One person who signs in with a provider.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoPerson {
    /// Person id (for the re-link routes).
    pub id: String,
    /// Full name.
    pub name: String,
    /// Email address. A re-link matches it with the verified email the provider sends.
    pub email: String,
    /// Role.
    pub role: Role,
    /// Linked, not linked, or allowed to re-link.
    pub status: SsoLinkStatus,
    /// When the current link was made.
    pub linked_at: Option<i64>,
    /// The current link was made by a re-link.
    pub relinked: bool,
    /// When their link to this provider was last removed.
    pub unlinked_at: Option<i64>,
    /// When a permission to re-link was last cancelled.
    pub relink_cancelled_at: Option<i64>,
    /// Who cancelled it (email address of the administrator).
    pub relink_cancelled_by: Option<String>,
    /// When the current permission to re-link was given.
    pub relink_allowed_at: Option<i64>,
    /// Who gave it (email address of the administrator).
    pub relink_allowed_by: Option<String>,
    /// Until when it can be used.
    pub relink_expires_at: Option<i64>,
    /// Last sign-in through this provider, kept when the link was removed.
    pub last_sign_in_at: Option<i64>,
    /// Why "Allow Re-Link" is not offered, for a person who is not linked.
    pub relink_blocked: Option<RelinkBlock>,
}

/// A provider (read-only) and its people.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoProviderPeople {
    /// Provider id (for the re-link routes).
    pub id: String,
    /// Slug in the redirect URI.
    pub slug: String,
    /// Preset.
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// The name on the sign-in button.
    pub button_name: String,
    /// Issuer.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Whether a client secret is stored. The secret itself is never returned.
    pub client_secret_set: bool,
    /// The redirect URI to register at the provider; `null` without
    /// `WEMAILIT_PUBLIC_URL`.
    pub redirect_uri: Option<String>,
    /// Its path.
    pub redirect_path: String,
    /// Who gets in.
    pub new_people: NewPeoplePolicy,
    /// Require a verified email address (re-link always does).
    pub require_verified_email: bool,
    /// When an administrator last changed the issuer.
    pub issuer_changed_at: Option<i64>,
    /// When an administrator last changed the client id.
    pub client_id_changed_at: Option<i64>,
    /// Its people, by name.
    pub people: Vec<SsoPerson>,
}

/// The Single Sign-On page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SingleSignOnAdminResponse {
    /// Single sign-on is on.
    pub enabled: bool,
    /// Administrators may sign in (and be re-linked) with single sign-on.
    pub allow_administrators: bool,
    /// How many days a permission to re-link lasts.
    pub relink_days: u32,
    /// The providers in button order.
    pub providers: Vec<SsoProviderPeople>,
}

/// The answer to "Allow Re-Link For All Not Linked".
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllowRelinkAllResponse {
    /// How many people were allowed to re-link.
    pub allowed: u32,
    /// How many people who are not linked were left out (administrators while
    /// "Allow Administrators" is off, people with a WeMailIt password).
    pub left_out: u32,
    /// The page afterwards.
    pub single_sign_on: SingleSignOnAdminResponse,
}

fn person_view(row: store::SsoPersonRow, allow_admins: bool) -> SsoPerson {
    let status = if row.link.is_some() {
        SsoLinkStatus::Linked
    } else if row.allowance.is_some() {
        SsoLinkStatus::RelinkAllowed
    } else {
        SsoLinkStatus::NotLinked
    };
    let relink_blocked = match status {
        SsoLinkStatus::Linked => None,
        _ if row.has_password => Some(RelinkBlock::Password),
        _ if row.user.role == Role::Administrator && !allow_admins => {
            Some(RelinkBlock::Administrator)
        }
        _ => None,
    };
    let (cancelled_at, cancelled_by) = row.relink_cancelled.unzip();
    SsoPerson {
        id: row.user.public_id,
        name: row.user.name,
        email: row.user.email,
        role: row.user.role,
        status,
        linked_at: row.link.map(|l| l.0),
        relinked: row.link.is_some_and(|l| l.1),
        unlinked_at: row.unlinked_at,
        relink_cancelled_at: cancelled_at,
        relink_cancelled_by: cancelled_by,
        relink_allowed_at: row.allowance.as_ref().map(|a| a.created_at),
        relink_allowed_by: row.allowance.as_ref().map(|a| a.created_by.clone()),
        relink_expires_at: row.allowance.as_ref().map(|a| a.expires_at),
        last_sign_in_at: row.last_sign_in_at,
        relink_blocked,
    }
}

fn page(
    conn: &Connection,
    state: &AppState,
    now: i64,
) -> anyhow::Result<SingleSignOnAdminResponse> {
    let sign_in = store::sign_in(conn)?;
    let allow_admins = sign_in.as_ref().is_some_and(|s| s.sso_allow_administrators);
    let providers = store::providers(conn)?
        .into_iter()
        .map(|p| {
            let (issuer_changed_at, client_id_changed_at) =
                store::provider_identity_changes(conn, &p.public_id)?;
            let people = store::sso_people(conn, &p.public_id, now)?
                .into_iter()
                .map(|row| person_view(row, allow_admins))
                .collect();
            Ok(SsoProviderPeople {
                client_secret_set: store::secret_exists(
                    conn,
                    &store::sso_secret_name(&p.public_id),
                )?,
                redirect_uri: super::oidc::redirect_uri(state, &p.slug),
                redirect_path: format!("/auth/oidc/{}/callback", p.slug),
                id: p.public_id,
                slug: p.slug,
                provider_type: p.provider_type,
                button_name: p.button_name,
                issuer: p.issuer,
                client_id: p.client_id,
                new_people: p.new_people,
                require_verified_email: p.require_verified_email,
                issuer_changed_at,
                client_id_changed_at,
                people,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(SingleSignOnAdminResponse {
        enabled: sign_in.is_some_and(|s| s.sso_enabled),
        allow_administrators: allow_admins,
        relink_days: u32::try_from(store::RELINK_SECONDS / 86_400)?,
        providers,
    })
}

fn not_found(what: &str) -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        format!("No such {what}."),
    )
}

fn refused(why: RelinkRefused) -> AppError {
    let message = match why {
        RelinkRefused::NotSingleSignOn => {
            "Only people created by single sign-on can be allowed to re-link."
        }
        RelinkRefused::HasPassword => {
            "This person has a WeMailIt password and signs in with it; they cannot be re-linked."
        }
        RelinkRefused::Disabled => "This person is disabled.",
        RelinkRefused::Linked => "This person is already linked to this provider.",
        RelinkRefused::LinkedElsewhere => {
            "This person is linked to another provider and signs in with it; they cannot be \
             re-linked here."
        }
        RelinkRefused::NeverLinked => {
            "Only people whose link to this provider was removed can be allowed to re-link."
        }
        RelinkRefused::Administrator => {
            "Administrators can be re-linked only while \"Allow Administrators\" is on."
        }
    };
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

fn provider(conn: &Connection, id: &str) -> anyhow::Result<Option<StoredProvider>> {
    Ok(store::providers(conn)?
        .into_iter()
        .find(|p| p.public_id == id))
}

/// At most this many addresses are named in the audit entry of "Allow Re-Link
/// For All Not Linked" (the entry gives the full count).
const BULK_AUDIT_TARGETS: usize = 200;

fn allow_admins(conn: &Connection) -> anyhow::Result<bool> {
    Ok(store::sign_in(conn)?.is_some_and(|s| s.sso_allow_administrators))
}

/// The providers (never their client secrets) and the people who sign in with
/// each.
///
/// Per provider: everyone not disabled who is linked to it or may re-link to it,
/// and everyone created by single sign-on whose link to it was removed and who
/// has no link to any provider. Expired
/// permissions to re-link are swept first. Subjects are not returned.
#[utoipa::path(
    get,
    path = "/admin/single-sign-on",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Providers and people", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_single_sign_on(
    State(state): State<AppState>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    let st = state.clone();
    Ok(Json(
        state
            .db()
            .call(move |c| {
                store::delete_expired_relink_allowances(c, now)?;
                page(c, &st, now)
            })
            .await?,
    ))
}

/// Allow one person to re-link to a provider.
///
/// For 7 days, once: the next single sign-on through this provider whose `email`
/// claim equals their address and is verified (`email_verified: true`, even when
/// the provider does not require it) links that sign-in to them. Only for people
/// created by single sign-on whose link to this provider was removed, who are
/// linked to no provider, not disabled and have no WeMailIt password;
/// administrators only while "Allow Administrators" is on. Replaces an earlier
/// permission. Needs a fresh "Confirm It Is You"; refused from the recovery
/// sign-in. Recorded as `sso.relink_allowed`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("userId" = String, Path, description = "Person id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Allowed; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider or person", body = ApiError),
        (status = 409, description = "`conflict`: this person cannot be allowed to re-link (the message says why)", body = ApiError),
    )
)]
pub async fn allow_relink(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    super::admin::refuse_from_recovery(&current, "who may re-link to single sign-on")?;
    super::account::require_proof(&current, now)?;
    let ip = ip.to_string();
    let st = state.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if let Some(why) =
                store::relink_refused(&tx, &target, &p.public_id, allow_admins(&tx)?)?
            {
                return Ok(Err(refused(why)));
            }
            let expires_at = store::allow_relink(&tx, &p, &target, &current.session.user, now)?;
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.relink_allowed",
                serde_json::json!({
                    "provider": p.slug,
                    "target": target.email,
                    "targetId": target.public_id,
                    "expiresAt": expires_at,
                    "bulk": false,
                }),
                now,
            )?;
            let view = page(&tx, &st, now)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

/// Allow everyone listed as not linked to a provider to re-link (as
/// [`allow_relink`] for each), leaving out those who cannot be: administrators
/// while "Allow Administrators" is off, and people with a WeMailIt password.
/// Needs a fresh "Confirm It Is You"; refused from the recovery sign-in. One
/// `sso.relink_allowed` entry for the whole action (`bulk: true`, how many were
/// allowed and left out, and up to 200 of their addresses).
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/allow-relink-all",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    responses(
        (status = 200, description = "How many were allowed and left out; the page afterwards", body = AllowRelinkAllResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
    )
)]
pub async fn allow_relink_all(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
) -> ApiResult<Json<AllowRelinkAllResponse>> {
    let now = state.clock().now();
    super::admin::refuse_from_recovery(&current, "who may re-link to single sign-on")?;
    super::account::require_proof(&current, now)?;
    let ip = ip.to_string();
    let st = state.clone();
    let answer = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let admins = allow_admins(&tx)?;
            let (mut allowed, mut left_out) = (0u32, 0u32);
            let mut targets = Vec::new();
            let mut expires = None;
            let mut truncated = false;
            for row in store::sso_people(&tx, &p.public_id, now)? {
                if row.link.is_some() || row.allowance.is_some() {
                    continue;
                }
                if store::relink_refused(&tx, &row.user, &p.public_id, admins)?.is_some() {
                    left_out += 1;
                    continue;
                }
                expires = Some(store::allow_relink(
                    &tx,
                    &p,
                    &row.user,
                    &current.session.user,
                    now,
                )?);
                if targets.len() < BULK_AUDIT_TARGETS {
                    targets.push(row.user.email);
                } else {
                    truncated = true;
                }
                allowed += 1;
            }
            // One entry for the whole action: one per person could push older
            // entries out of the capped audit log.
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.relink_allowed",
                serde_json::json!({
                    "provider": p.slug,
                    "bulk": true,
                    "allowed": allowed,
                    "leftOut": left_out,
                    "targets": targets,
                    "targetsTruncated": truncated,
                    "expiresAt": expires,
                }),
                now,
            )?;
            let view = page(&tx, &st, now)?;
            tx.commit()?;
            Ok(Ok(AllowRelinkAllResponse {
                allowed,
                left_out,
                single_sign_on: view,
            }))
        })
        .await??;
    Ok(Json(answer))
}

/// Cancel a person's permission to re-link. It only takes access away, so it
/// needs no "Confirm It Is You". Recorded as `sso.relink_cancelled`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/people/{userId}/cancel-relink",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("userId" = String, Path, description = "Person id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Cancelled; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider or person", body = ApiError),
        (status = 409, description = "`conflict`: this person has no permission to re-link (it was used, expired or cancelled)", body = ApiError),
    )
)]
pub async fn cancel_relink(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    let ip = ip.to_string();
    let st = state.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if !store::cancel_relink(
                &tx,
                &p.public_id,
                target.id,
                &current.session.user.email,
                now,
            )? {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "This person has no permission to re-link: it was used, expired or cancelled.",
                )));
            }
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.relink_cancelled",
                serde_json::json!({
                    "provider": p.slug,
                    "target": target.email,
                    "targetId": target.public_id,
                }),
                now,
            )?;
            let view = page(&tx, &st, now)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}
