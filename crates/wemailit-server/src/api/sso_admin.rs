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
//! when it is used). Allowing one person works from the recovery sign-in too
//! (an administrator can always recover another person's account; owner's
//! decision, 2026-12-05), never for yourself and there never for an
//! administrator; Allow All does not. From the recovery sign-in nothing that
//! decides who signs in as whom may change: Change Provider, Remove Provider,
//! Remove Link, Add Person and every single sign-on part of `PUT
//! /admin/settings/sign-in` are refused there (security review H1). A change of the provider's
//! issuer, client id or email claim, removing the provider, disabling the person
//! or the person being linked anywhere withdraws the permission. Allowing,
//! cancelling and using a permission are recorded in the audit log
//! (`sso.relink_allowed`, one entry for the bulk action; `sso.relink_cancelled`,
//! `sso.relinked`).
//!
//! # Change Provider, Remove Provider
//!
//! One provider is changed ([`change_provider`]) or removed ([`remove_provider`])
//! through the same checks and save as the sign-in settings
//! (`PUT /admin/settings/sign-in`, see [`super::admin`]), with the other
//! providers and methods as they are. The client secret is never returned and is
//! replaced only when a new one is sent. [`check_provider`] says, without saving,
//! what a change would do (links removed and whose, permissions to re-link and
//! invitations cancelled, whether "Confirm It Is You" is needed), so the page
//! never guesses.
//!
//! # Test Connection
//!
//! [`test_provider`] fetches a saved provider's discovery document and signing
//! keys as First Time Setup does (`super::setup::test_issuer`) and answers with
//! the same fixed outcome. The client id and secret are not sent and nothing is
//! stored, so it needs no "Confirm It Is You"; the recovery sign-in is refused.
//! Recorded as `sso.provider_tested`.
//!
//! # Remove Link
//!
//! [`remove_link`] removes one person's link to one provider, keeps it in the
//! link history (they then show as not linked and can be allowed to re-link),
//! and ends their sessions and pending sign-ins through that provider
//! (`sso.link_removed`). An administrator cannot remove their own link. The
//! removed identity is remembered (`sso_removed_identities`): "Create An Account
//! Automatically" does not make it a new person (`link_removed`) until the
//! identity is linked again (the person re-links with a permission, or an added
//! person). Allowing a re-link alone does not lift it, so a permission that is
//! cancelled or expires unused leaves the identity blocked.
//!
//! # Add Person
//!
//! For a provider set to "Only People An Administrator Has Added",
//! [`add_person`] records an invitation (name, email address, the provider's
//! issuer and client id at the time, who added them; 7 days, once). Nobody is
//! created until that person signs in: then, after the ID token is fully valid
//! and only when no link matches, the `email` claim (whatever claim the provider
//! is set to read), ASCII only, must equal the invitation's address, with
//! `email_verified` exactly `true` unless the provider's "require verified
//! email" is off, and the invitation must still name the provider's
//! current issuer and client id. The person (role user, never an administrator)
//! and the link are created in one transaction (see [`super::oidc`]); when a
//! second step follows they are created provisional and claim the invitation,
//! and only finishing that sign-in makes them a person and uses the invitation
//! up. A provisional person whose sign-in was abandoned, refused or cancelled is
//! deleted (it was never a real person) and the invitation is usable again. Not
//! from the recovery sign-in.
//! Recorded as `sso.person_added`, `sso.person_add_cancelled` and
//! `sso.person_joined`.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::collections::BTreeSet;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn as Connection;

use super::admin::{audit_admin, same_issuer, sign_in_view, SaveContext};
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use super::setup::TestSsoResponse;
use super::sso_mail::{SsoMailcow, SsoPersonMail};
use crate::settings::{
    is_ascii_email, normalize_email, FieldError, MailAccess, NewPeoplePolicy, SecretString,
    SignInMethodsInput, SignInMethodsView, SingleSignOnInput, SsoProviderInput, SsoProviderType,
};
use crate::store::{self, InvitationRefused, RelinkRefused, Role, StoredProvider};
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
    /// The current link was made by a re-link in the last 7 days (the page
    /// shows "Re-Linked").
    pub relinked_recently: bool,
    /// When an administrator last removed their link to this provider (not
    /// set when the person unlinked it themselves).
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
    /// Their mailbox; `null` when single sign-on does not matter for it (they
    /// linked it with its password), or they are not linked.
    pub mail: Option<SsoPersonMail>,
}

/// A provider (read-only) and its people.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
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
    /// Requested scopes.
    pub scopes: Vec<String>,
    /// The claim that holds the person's email address.
    pub email_claim: String,
    /// The group at the provider whose members are administrators; `null` when
    /// none is set.
    pub admin_group: Option<String>,
    /// The group at the provider whose members can sign in when `newPeople` is
    /// `group_members`; `null` when none is set.
    pub users_group: Option<String>,
    /// With `group_members`: when the last sign-in came without a list of groups
    /// and was refused; `null` once a sign-in has one.
    pub groups_missing_at: Option<i64>,
    /// Who gets in.
    pub new_people: NewPeoplePolicy,
    /// Require a verified email address (re-link always does).
    pub require_verified_email: bool,
    /// The administrator stated that the provider is on a private network.
    pub private_network: bool,
    /// How its people get their mailbox.
    pub mail_access: MailAccess,
    /// When an administrator last changed the issuer.
    pub issuer_changed_at: Option<i64>,
    /// When an administrator last changed the client id.
    pub client_id_changed_at: Option<i64>,
    /// Its people, by name.
    pub people: Vec<SsoPerson>,
    /// People an administrator added who have not signed in yet (unexpired
    /// invitations), by name.
    pub invitations: Vec<SsoInvitationView>,
    /// The provider's settings as they are now (with "Allow Administrators"),
    /// as an opaque value. The Change Provider form sends it back as `version`:
    /// a change saved by someone else meanwhile is then refused with `409`.
    pub version: String,
    /// The administrator viewing the page signed in with this provider: removing
    /// it signs them out too.
    pub your_session: bool,
}

/// The `409 conflict` message when a provider's `version` is stale (Change
/// Provider, and `PUT /admin/settings/sign-in` with a `version`).
pub(super) const STALE_PROVIDER: &str = "This provider was changed by someone else after you \
     opened the form, so nothing was saved. Close the form and open Change Provider again to \
     see the current settings.";

/// An opaque value that changes whenever the provider's stored settings or
/// "Allow Administrators" change (the Change Provider form's optimistic check).
pub(super) fn provider_version(p: &StoredProvider, allow_administrators: bool) -> String {
    let digest = crate::crypto::sha256(format!("{p:?}|{allow_administrators}").as_bytes());
    crate::crypto::b64url(&digest[..16])
}

/// A person an administrator added who has not signed in yet.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoInvitationView {
    /// Invitation id (for "Cancel").
    pub id: String,
    /// The name they get.
    pub name: String,
    /// The address the provider must send for them (verified, unless the
    /// provider's "require verified email" is off).
    pub email: String,
    /// When they were added.
    pub created_at: i64,
    /// Who added them (email address of the administrator).
    pub created_by: String,
    /// Until when they can sign in once.
    pub expires_at: i64,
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
    /// Whether WeMailIt can connect mailboxes in Mailcow now.
    pub mailcow: SsoMailcow,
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

/// How long the page shows "Re-Linked" after a re-link.
const RELINKED_TAG_SECONDS: i64 = 7 * 24 * 3600;

fn person_view(row: store::SsoPersonRow, allow_admins: bool, now: i64) -> SsoPerson {
    let status = if row.link.is_some() {
        SsoLinkStatus::Linked
    } else if row.allowance.is_some() {
        SsoLinkStatus::RelinkAllowed
    } else {
        SsoLinkStatus::NotLinked
    };
    let relink_blocked = match status {
        SsoLinkStatus::Linked => None,
        // A person whose link an administrator removed may be allowed even
        // with a password (`store::relink_grant_refused`): the permission lets
        // them link it again themselves.
        _ if row.has_password && row.unlinked_at.is_none() => Some(RelinkBlock::Password),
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
        relinked_recently: row
            .link
            .is_some_and(|(at, relinked)| relinked && at > now - RELINKED_TAG_SECONDS),
        unlinked_at: row.unlinked_at,
        relink_cancelled_at: cancelled_at,
        relink_cancelled_by: cancelled_by,
        relink_allowed_at: row.allowance.as_ref().map(|a| a.created_at),
        relink_allowed_by: row.allowance.as_ref().map(|a| a.created_by.clone()),
        relink_expires_at: row.allowance.as_ref().map(|a| a.expires_at),
        last_sign_in_at: row.last_sign_in_at,
        relink_blocked,
        mail: None,
    }
}

/// The page as the administrator whose session signed in with `session_method` sees it.
fn page(
    conn: &Connection,
    state: &AppState,
    now: i64,
    session_method: &str,
) -> anyhow::Result<SingleSignOnAdminResponse> {
    let sign_in = store::sign_in(conn)?;
    let allow_admins = sign_in.as_ref().is_some_and(|s| s.sso_allow_administrators);
    let mail = store::sso_mail::shared(conn)?;
    let providers = store::providers(conn)?
        .into_iter()
        .map(|p| {
            let (issuer_changed_at, client_id_changed_at) =
                store::provider_identity_changes(conn, &p.public_id)?;
            let people = store::sso_people(conn, &p.public_id, now)?
                .into_iter()
                .map(|row| {
                    let (user_id, linked) = (row.user.id, row.link.is_some());
                    let mut view = person_view(row, allow_admins, now);
                    if linked {
                        view.mail =
                            super::sso_mail::person_mail(conn, &mail, user_id, &p.public_id, now)?;
                    }
                    Ok(view)
                })
                .collect::<anyhow::Result<_>>()?;
            let invitations = store::sso_invitations(conn, &p.public_id, now)?
                .into_iter()
                .map(|i| SsoInvitationView {
                    id: i.public_id,
                    name: i.name,
                    email: i.email,
                    created_at: i.created_at,
                    created_by: i.created_by,
                    expires_at: i.expires_at,
                })
                .collect();
            Ok(SsoProviderPeople {
                version: provider_version(&p, allow_admins),
                your_session: session_method == store::session_method_sso(&p.public_id),
                client_secret_set: store::secret_exists(
                    conn,
                    &store::sso_secret_name(&p.public_id),
                )?,
                redirect_uri: super::oidc::redirect_uri(state, &p.slug),
                groups_missing_at: if p.new_people == NewPeoplePolicy::GroupMembers {
                    store::groups_missing_at(conn, &p.public_id)?
                } else {
                    None
                },
                redirect_path: format!("/auth/oidc/{}/callback", p.slug),
                id: p.public_id,
                slug: p.slug,
                provider_type: p.provider_type,
                button_name: p.button_name,
                issuer: p.issuer,
                client_id: p.client_id,
                scopes: p.scopes,
                email_claim: p.email_claim,
                admin_group: p.admin_group,
                users_group: p.users_group,
                new_people: p.new_people,
                require_verified_email: p.require_verified_email,
                private_network: p.private_network,
                mail_access: p.mail_access,
                issuer_changed_at,
                client_id_changed_at,
                people,
                invitations,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(SingleSignOnAdminResponse {
        enabled: sign_in.is_some_and(|s| s.sso_enabled),
        allow_administrators: allow_admins,
        relink_days: u32::try_from(store::RELINK_SECONDS / 86_400)?,
        mailcow: super::sso_mail::mailcow_status(conn)?,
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
    current: CurrentSession,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    let st = state.clone();
    Ok(Json(
        state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                store::delete_expired_relink_allowances(&tx, now)?;
                store::delete_orphan_provisional_people(&tx, now)?;
                store::delete_expired_sso_invitations(&tx, now)?;
                tx.commit()?;
                page(c, &st, now, &current.session.method)
            })
            .await?,
    ))
}

/// The page as it is now, after a change that was made elsewhere.
pub(super) async fn read_page(
    state: &AppState,
    current: &CurrentSession,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let (st, now) = (state.clone(), state.clock().now());
    let method = current.session.method.clone();
    Ok(Json(
        state.db().call(move |c| page(c, &st, now, &method)).await?,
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
/// permission. Needs a fresh "Confirm It Is You"; never for yourself. Works
/// from the recovery sign-in too (an administrator can always recover another
/// person's account; owner's decision, 2026-12-05), but there never for an
/// administrator (409). Recorded as `sso.relink_allowed`, with
/// `fromRecoverySignIn`.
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
        (status = 409, description = "`conflict`: this person cannot be allowed to re-link (the message says why; from the recovery sign-in also any administrator)", body = ApiError),
    )
)]
pub async fn allow_relink(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    // Allowed from the recovery sign-in (owner's decision, 2026-12-05). Still
    // an administrator (route class), still a fresh proof, never yourself
    // (below), and the audit entry says the recovery sign-in was used.
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    super::account::require_proof(&current, now)?;
    let ip = ip.to_string();
    let st = state.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Read again here: another administrator may have blocked or
            // demoted this one a moment ago.
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            // As for Remove Link: never for oneself (security recheck L-C).
            if target.id == current.session.user.id {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "You cannot allow yourself to re-link. Ask another administrator.",
                )));
            }
            if store::out_of_group_reach(&tx, current.session.user.id, &target)? {
                return Ok(Err(super::admin::group_administrator_refused()));
            }
            // From the recovery sign-in, never an administrator (owner's
            // decision, security review H1): re-linking an administrator to
            // an identity would give a normal administrator session.
            if from_recovery && target.role == Role::Administrator {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "You cannot allow an administrator to re-link from the recovery sign-in. \
                     Sign in normally to do this.",
                )));
            }
            // A person who linked it themselves and whose link an
            // administrator removed may be allowed too (Settings → Sign-In
            // Methods uses the permission); see `store::relink_grant_refused`.
            if let Some(why) =
                store::relink_grant_refused(&tx, &target, &p.public_id, allow_admins(&tx)?)?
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
                    "fromRecoverySignIn": from_recovery,
                }),
                now,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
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
                // Never the administrator asking (as for the single one).
                if row.user.id == current.session.user.id
                    || store::relink_refused(&tx, &row.user, &p.public_id, admins)?.is_some()
                {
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
            let view = page(&tx, &st, now, &current.session.method)?;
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
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

// ---------------------------------------------------------------------------
// Change Provider, Remove Provider
// ---------------------------------------------------------------------------

/// One provider's settings as the Change Provider form sends them. The button
/// order is kept as it is.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // the form's checkboxes, as sent
pub struct ProviderChangeInput {
    /// Provider preset (only changes the help in the form).
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// Shown as "Sign In With …". 1–64 characters. The redirect URI stays the
    /// same.
    pub button_name: String,
    /// Issuer or discovery URL (https). Omit for Google.
    #[serde(default)]
    pub issuer: Option<String>,
    /// OAuth client id.
    pub client_id: String,
    /// A new client secret. Write-only. Omit or `null` to keep the stored one,
    /// unless the issuer changes (then `422 resend_required`).
    #[serde(default)]
    #[schema(value_type = Option<String>, format = Password, write_only)]
    pub client_secret: Option<SecretString>,
    /// Requested scopes; must include `openid`.
    pub scopes: Vec<String>,
    /// The claim that holds the email address.
    pub email_claim: String,
    /// The group at the provider whose members are administrators. An empty
    /// string removes it; omit or `null` to keep the stored one. Any change
    /// takes the role at once from everyone who had it through the old group.
    #[serde(default)]
    pub admin_group: Option<String>,
    /// The group at the provider whose members can sign in; required with
    /// `newPeople` `group_members`, ignored otherwise. An empty string removes
    /// it; omit or `null` to keep the stored one.
    #[serde(default)]
    pub users_group: Option<String>,
    /// Who gets in. With `group_members` sign-ins through the provider last one
    /// day at most, also those already open.
    pub new_people: NewPeoplePolicy,
    /// Require a verified email address to create a person (also one an
    /// administrator added).
    pub require_verified_email: bool,
    /// The provider is on a private network.
    pub private_network: bool,
    /// How people who sign in with it get their mailbox; omit or `null` to keep
    /// the stored value. Changing it ends no connection.
    #[serde(default)]
    pub mail_access: Option<MailAccess>,
    /// People cannot change or choose their own email address at the provider.
    /// Must be `true` when `mailAccess` becomes `automatic`, otherwise `422`
    /// with the field code `required`. Ignored by the check. Default `false`.
    #[serde(default)]
    pub mail_addresses_trusted: bool,
    /// Let administrators sign in through single sign-on. A server setting, the
    /// same for every provider.
    pub allow_administrators: bool,
    /// Accept that this change deletes the provider's identity links (a new
    /// issuer or client id). Without `true` such a change is refused with
    /// `409 conflict`. Default `false`.
    #[serde(default)]
    pub remove_identity_links: bool,
    /// The provider's `version` from `GET /admin/single-sign-on` when the form
    /// was opened. When sent and the provider (or "Allow Administrators") has
    /// changed since, nothing is saved: `409 conflict`. Ignored by the check.
    #[serde(default)]
    pub version: Option<String>,
}

/// What removing a provider is told.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveProviderInput {
    /// Accept that removing the provider deletes its identity links. Without
    /// `true` the removal of a provider with links is refused with
    /// `409 conflict`. Default `false`.
    #[serde(default)]
    pub remove_identity_links: bool,
    /// The ids of the people the administrator was shown would lose their link
    /// (the provider's people with status `linked` on `GET
    /// /admin/single-sign-on`). When given, the removal goes ahead only if
    /// exactly these people are linked when it is made (compared inside its
    /// transaction, in any order); otherwise `409 conflict` with the field code
    /// `links_at_risk` and nothing is removed. Optional; the web client always
    /// sends it.
    #[serde(default)]
    pub expected_linked_people: Option<Vec<String>>,
}

/// A person who would lose their link.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoPersonName {
    /// Full name.
    pub name: String,
    /// Email address.
    pub email: String,
}

/// What saving a provider change would do. Nothing is saved.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one answer per question the form asks
pub struct ProviderChangeEffects {
    /// The issuer changes (a trailing `/` alone does not count).
    pub issuer_changed: bool,
    /// Only a trailing `/` of the issuer changes: links stay.
    pub issuer_spelling_only: bool,
    /// The client id changes.
    pub client_id_changed: bool,
    /// The email claim changes.
    pub email_claim_changed: bool,
    /// How many identity links saving removes.
    pub links_removed: i64,
    /// Whose links, by name.
    pub people: Vec<SsoPersonName>,
    /// Whose unexpired permissions to re-link saving cancels, by name.
    pub relinks_cancelled: Vec<String>,
    /// Whose invitations (people added who have not signed in yet) saving
    /// cancels, by name.
    pub invitations_cancelled: Vec<String>,
    /// The issuer changes and a client secret is stored: the change must send
    /// the secret again.
    pub client_secret_needed: bool,
    /// Saving needs a fresh "Confirm It Is You" that this session does not have.
    pub confirm_required: bool,
}

/// The provider settings as they are, for every provider and method.
fn stored_input(
    conn: &Connection,
    before: &SignInMethodsView,
    allow_administrators: bool,
) -> anyhow::Result<SignInMethodsInput> {
    let providers = store::providers(conn)?
        .into_iter()
        .map(|p| SsoProviderInput {
            id: Some(p.public_id),
            provider_type: p.provider_type,
            button_name: p.button_name,
            issuer: Some(p.issuer),
            client_id: p.client_id,
            client_secret: None,
            scopes: p.scopes,
            email_claim: Some(p.email_claim),
            admin_group: p.admin_group,
            users_group: p.users_group,
            new_people: p.new_people,
            require_verified_email: p.require_verified_email,
            private_network: p.private_network,
            mail_access: Some(p.mail_access),
            mail_addresses_trusted: false,
            version: None,
        })
        .collect();
    Ok(SignInMethodsInput {
        local_accounts: before.local_accounts.clone(),
        mailbox_login: before.mailbox_login.clone(),
        single_sign_on: SingleSignOnInput {
            enabled: before.single_sign_on.enabled,
            providers,
            allow_administrators,
            remove_identity_links: false,
        },
    })
}

/// The sign-in settings with `old` replaced by the form's values, and the
/// provider's position.
fn changed_input(
    conn: &Connection,
    before: &SignInMethodsView,
    old: &StoredProvider,
    body: ProviderChangeInput,
) -> anyhow::Result<(SignInMethodsInput, usize)> {
    let mut input = stored_input(conn, before, body.allow_administrators)?;
    let index = input
        .single_sign_on
        .providers
        .iter()
        .position(|p| p.id.as_deref() == Some(old.public_id.as_str()))
        .ok_or_else(|| anyhow::anyhow!("provider {} vanished", old.public_id))?;
    let p = &mut input.single_sign_on.providers[index];
    p.provider_type = body.provider_type;
    p.button_name = body.button_name;
    p.issuer = body.issuer;
    p.client_id = body.client_id;
    p.client_secret = body.client_secret;
    p.scopes = body.scopes;
    p.email_claim = Some(body.email_claim);
    if body.admin_group.is_some() {
        p.admin_group = body.admin_group;
    }
    if body.users_group.is_some() {
        p.users_group = body.users_group;
    }
    p.new_people = body.new_people;
    p.require_verified_email = body.require_verified_email;
    p.private_network = body.private_network;
    if body.mail_access.is_some() {
        p.mail_access = body.mail_access;
    }
    p.mail_addresses_trusted = body.mail_addresses_trusted;
    Ok((input, index))
}

/// Field errors of the edited provider under the form's own names (`issuer`,
/// `clientSecret`, …); others as they are.
fn form_fields(fields: Vec<FieldError>, index: usize) -> Vec<FieldError> {
    let prefix = format!("singleSignOn.providers[{index}].");
    fields
        .into_iter()
        .map(|mut f| {
            if let Some(rest) = f.field.strip_prefix(&prefix) {
                f.field = rest.to_owned();
            } else if f.field == "singleSignOn.allowAdministrators" {
                "allowAdministrators".clone_into(&mut f.field);
            }
            f
        })
        .collect()
}

/// What changes between the stored provider and the validated new values, and
/// whether saving needs a fresh "Confirm It Is You".
#[allow(clippy::struct_excessive_bools)]
struct ProviderDiff {
    identity_changed: bool,
    issuer_changed: bool,
    client_id_changed: bool,
    needs_proof: bool,
}

fn provider_diff(
    old: &StoredProvider,
    new: &crate::settings::SsoProvider,
    checks: &super::admin::SaveChecks,
) -> ProviderDiff {
    let issuer_changed = !same_issuer(&old.issuer, &new.issuer);
    let client_id_changed = old.client_id != new.client_id;
    let identity_changed = issuer_changed || client_id_changed;
    ProviderDiff {
        identity_changed,
        issuer_changed,
        client_id_changed,
        // The one decision of every route that saves sign-in settings.
        needs_proof: checks.needs_proof(),
    }
}

/// Change one provider (the Change Provider form). The client secret is
/// replaced only when `clientSecret` is sent; it is never returned.
///
/// A new issuer (a trailing `/` alone does not count) or client id removes the
/// provider's identity links and ends every single sign-on session: refused
/// with `409 conflict` unless `removeIdentityLinks` is `true`. A new issuer
/// needs the client secret again (`422 resend_required` on `clientSecret`).
/// Changing the issuer or client id, the email claim, the administrators group,
/// "require verified email", who gets in, or turning on `mailAccess: automatic`, "Allow Administrators" or "private
/// network" needs a fresh "Confirm It Is You" (checked after the `409`; the
/// same rules as `PUT /admin/settings/sign-in`). With `version`, a provider
/// changed by someone else since the form was opened is refused (`409`). A
/// change of the issuer, client id, email claim or who gets in cancels the
/// provider's invitations; of the issuer, client id or email claim, its
/// permissions to re-link. Field errors name the form's fields (`buttonName`,
/// `issuer`, `clientId`, `clientSecret`, `scopes`, `emailClaim`,
/// `adminGroup`, `usersGroup`). Recorded as `sso.provider_changed` (never the secret).
#[utoipa::path(
    put,
    path = "/admin/single-sign-on/providers/{providerId}",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    request_body = ProviderChangeInput,
    responses(
        (status = 200, description = "Saved; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 409, description = "`conflict`: the provider changed since the form's `version`, or the change removes identity links (the message says how many) and `removeIdentityLinks` is not `true`, or you are an administrator through a provider's group and the change sets or changes such a group, or the issuer or client id of a provider with one; nothing was saved", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn change_provider(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
    ApiJson(body): ApiJson<ProviderChangeInput>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    // A provider decides who can sign in as whom (security review H1).
    super::admin::refuse_from_recovery(&current, "single sign-on providers")?;
    let now = state.clock().now();
    let ip = ip.to_string();
    let st = state.clone();
    let (view, forget) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(old) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let acknowledged = body.remove_identity_links;
            let before = sign_in_view(&tx)?;
            // The form sends the whole provider: if someone saved a change since
            // it was opened, saving now would silently undo theirs.
            if body.version.as_deref().is_some_and(|v| {
                v != provider_version(&old, before.single_sign_on.allow_administrators)
            }) {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    STALE_PROVIDER,
                )));
            }
            let (input, index) = changed_input(&tx, &before, &old, body)?;
            let cfg = match super::admin::validate_save(&tx, &input)? {
                Ok(cfg) => cfg,
                Err(fields) => return Ok(Err(AppError::validation(form_fields(fields, index)))),
            };
            if let Some(refused) =
                super::admin::refuse_new_group(&tx, current.session.user.id, &cfg)?
            {
                return Ok(Err(refused));
            }
            let checks = super::admin::save_checks(&tx, &before, &cfg)?;
            let diff = provider_diff(&old, &cfg.providers[index], &checks);
            if checks.links_at_risk > 0 && !acknowledged {
                return Ok(Err(super::admin::links_conflict(
                    checks.links_at_risk,
                    "removeIdentityLinks",
                )));
            }
            if diff.needs_proof && current.session.confirmed_until <= now {
                return Ok(Err(AppError::confirm_required()));
            }
            let (_, changes) = super::admin::save_sign_in(
                &tx,
                st.keys(),
                &SaveContext {
                    current: &current,
                    ip: &ip,
                    action: "sso.provider_changed",
                    now,
                },
                &cfg,
                &before,
                &checks,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok((view, changes.forget)))
        })
        .await??;
    super::admin::after_sign_in_saved(&state, &forget).await?;
    Ok(Json(view))
}

/// Validates a change for [`check_provider`]: as saving would, except that a
/// missing client secret is not an error (the form never sends it to be
/// checked).
fn validate_for_check(
    conn: &Connection,
    mut input: SignInMethodsInput,
    index: usize,
) -> anyhow::Result<Result<crate::settings::SignInConfig, Vec<FieldError>>> {
    match super::admin::validate_save(conn, &input)? {
        Ok(cfg) => Ok(Ok(cfg)),
        Err(fields) => {
            let secret_field = format!("singleSignOn.providers[{index}].clientSecret");
            let others: Vec<FieldError> = fields
                .into_iter()
                .filter(|f| !(f.field == secret_field && f.code == "resend_required"))
                .collect();
            if !others.is_empty() {
                return Ok(Err(others));
            }
            // Only the secret is missing: check as if it were sent.
            input.single_sign_on.providers[index].client_secret = Some(SecretString::new("-"));
            super::admin::validate_save(conn, &input)
        }
    }
}

/// What saving a provider change would do, without saving: whether the issuer
/// or client id changes (or only a trailing `/`), how many links and whose it
/// removes, whose permissions to re-link and invitations it cancels, whether
/// the client secret is needed again, and whether a "Confirm It Is You" is
/// needed. `clientSecret` and `removeIdentityLinks` are ignored. Invalid values
/// answer `422` as saving would (except the missing secret).
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/check",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    request_body = ProviderChangeInput,
    responses(
        (status = 200, description = "What saving would do", body = ProviderChangeEffects),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn check_provider(
    State(state): State<AppState>,
    current: CurrentSession,
    Path(provider_id): Path<String>,
    ApiJson(mut body): ApiJson<ProviderChangeInput>,
) -> ApiResult<Json<ProviderChangeEffects>> {
    let now = state.clock().now();
    body.client_secret = None;
    body.mail_addresses_trusted = true;
    let effects = state
        .db()
        .call(move |c| {
            let Some(old) = provider(c, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let before = sign_in_view(c)?;
            let (input, index) = changed_input(c, &before, &old, body)?;
            let cfg = match validate_for_check(c, input, index)? {
                Ok(cfg) => cfg,
                Err(fields) => return Ok(Err(AppError::validation(form_fields(fields, index)))),
            };
            let checks = super::admin::save_checks(c, &before, &cfg)?;
            let new = &cfg.providers[index];
            let diff = provider_diff(&old, new, &checks);
            let email_claim_changed = old.email_claim != new.email_claim;
            // As the database triggers withdraw them: any change of the stored
            // issuer or client id (even a trailing `/`) or of the email claim;
            // invitations also when who gets in changes.
            let stored_changed =
                old.issuer != new.issuer || old.client_id != new.client_id || email_claim_changed;
            let relinks_cancelled = if stored_changed {
                store::sso_relink_names(c, &old.public_id, now)?
            } else {
                Vec::new()
            };
            let invitations_cancelled = if stored_changed || old.new_people != new.new_people {
                store::sso_invitations(c, &old.public_id, now)?
                    .into_iter()
                    .map(|i| i.name)
                    .collect()
            } else {
                Vec::new()
            };
            let people = if diff.identity_changed {
                store::sso_linked_people(c, &old.public_id)?
                    .into_iter()
                    .map(|(name, email)| SsoPersonName { name, email })
                    .collect()
            } else {
                Vec::new()
            };
            Ok(Ok(ProviderChangeEffects {
                issuer_changed: diff.issuer_changed,
                issuer_spelling_only: !diff.issuer_changed && old.issuer != new.issuer,
                client_id_changed: diff.client_id_changed,
                email_claim_changed,
                links_removed: checks.links_at_risk,
                people,
                relinks_cancelled,
                invitations_cancelled,
                client_secret_needed: diff.issuer_changed
                    && store::secret_exists(c, &store::sso_secret_name(&old.public_id))?,
                confirm_required: diff.needs_proof && current.session.confirmed_until <= now,
            }))
        })
        .await??;
    Ok(Json(effects))
}

/// Test a saved provider: its discovery document and signing keys.
///
/// Fetches both with the same rules as a sign-in and answers with the same
/// outcomes as `POST /setup/sso/test`. The client id and secret are not sent and
/// nothing is stored. One test at a time per administrator, two server-wide; ten
/// per administrator, ten per client address and a hundred server-wide per 15
/// minutes. Recorded as `sso.provider_tested`, also when the client goes away
/// before the answer.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/test",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    responses(
        (status = 200, description = "What was found (also when the provider cannot be used)", body = TestSsoResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 429, description = "`rate_limited`: a check is already running, or too many checks (`Retry-After` says when to try again)", body = ApiError),
    )
)]
pub async fn test_provider(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
) -> ApiResult<Json<TestSsoResponse>> {
    super::admin::refuse_from_recovery(&current, "single sign-on providers")?;
    let Some(p) = state.db().call(move |c| provider(c, &provider_id)).await? else {
        return Err(not_found("provider"));
    };
    // The claim and limits of the setup checks, which end with setup: here per
    // administrator, so signing in again does not start a new count.
    let user = current.session.user.id;
    let mut key = [0_u8; 32];
    key[..8].copy_from_slice(&user.to_be_bytes());
    let Some(claim) = state.claim_setup_detection(key) else {
        return Err(super::setup::check_busy());
    };
    super::setup::hit_detection_limits(&state, &format!("user:{user}"), ip)?;

    let public_url_set = state.public_origin().is_some();
    // A task of its own (at most about 30 seconds): the audit row is written and
    // the claim held to the end even when the client goes away.
    let outcome = tokio::spawn(async move {
        let _claim = claim;
        let (outcome, host) = super::setup::test_issuer(&state, &p.issuer, p.private_network).await;
        let now = state.clock().now();
        let ip = ip.to_string();
        state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                audit_admin(
                    &tx,
                    &current,
                    &ip,
                    "sso.provider_tested",
                    serde_json::json!({
                        "provider": p.slug,
                        "host": host,
                        "privateNetwork": p.private_network,
                        "outcome": outcome,
                    }),
                    now,
                )?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        Ok::<_, AppError>(outcome)
    })
    .await
    .map_err(|_| AppError::Internal(anyhow::anyhow!("the test ended without an answer")))??;
    Ok(Json(TestSsoResponse {
        outcome,
        public_url_set,
    }))
}

/// Remove a provider: its button leaves the sign-in page, its identity links,
/// permissions to re-link and invitations are deleted, and everyone signed in
/// with it is signed out, the administrator making the change too when their own
/// session came from it (the web client says so before they confirm). Nobody is
/// deleted. Removing the last provider turns single sign-on off; refused with
/// `409 conflict` when no other sign-in method is on. A provider with links is
/// refused with `409 conflict` unless `removeIdentityLinks` is `true`. Needs a
/// fresh "Confirm It Is You" (checked after the `409`). Recorded as
/// `sso.provider_removed`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/remove",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    request_body = RemoveProviderInput,
    responses(
        (status = 200, description = "Removed; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 409, description = "`conflict`: the provider has links and `removeIdentityLinks` is not `true`, or `expectedLinkedPeople` is given and is not exactly the people linked now (both with the field code `links_at_risk`), or it is the only way left to sign in; nothing was removed", body = ApiError),
        (status = 422, description = "`validation_failed`: the remaining sign-in settings are not valid", body = ApiError),
    )
)]
pub async fn remove_provider(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
    ApiJson(body): ApiJson<RemoveProviderInput>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    // A provider decides who can sign in as whom (security review H1).
    super::admin::refuse_from_recovery(&current, "single sign-on providers")?;
    let now = state.clock().now();
    let ip = ip.to_string();
    let st = state.clone();
    let (view, forget) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(old) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let before = sign_in_view(&tx)?;
            let mut input = stored_input(&tx, &before, before.single_sign_on.allow_administrators)?;
            input
                .single_sign_on
                .providers
                .retain(|p| p.id.as_deref() != Some(old.public_id.as_str()));
            if input.single_sign_on.providers.is_empty() {
                // The last provider: single sign-on goes off with it.
                input.single_sign_on.enabled = false;
            }
            let cfg = match super::admin::validate_save(&tx, &input)? {
                Ok(cfg) => cfg,
                Err(fields) if fields.iter().any(|f| f.code == "no_method_enabled") => {
                    return Ok(Err(AppError::new(
                        StatusCode::CONFLICT,
                        ErrorCode::Conflict,
                        "Single sign-on is the only way to sign in that is on. Turn on \
                         another sign-in method before removing this provider.",
                    )));
                }
                Err(fields) => return Ok(Err(AppError::validation(fields))),
            };
            let checks = super::admin::save_checks(&tx, &before, &cfg)?;
            if checks.links_at_risk > 0 && !body.remove_identity_links {
                return Ok(Err(super::admin::links_conflict(
                    checks.links_at_risk,
                    "removeIdentityLinks",
                )));
            }
            // The links removed must be those of exactly the people the
            // administrator agreed to, as they are now.
            if let Some(expected) = &body.expected_linked_people {
                let linked: BTreeSet<String> = store::sso_people(&tx, &old.public_id, now)?
                    .into_iter()
                    .filter(|row| row.link.is_some())
                    .map(|row| row.user.public_id)
                    .collect();
                let expected: BTreeSet<String> = expected.iter().cloned().collect();
                if linked != expected {
                    let mut changed =
                        super::admin::links_conflict(checks.links_at_risk, "expectedLinkedPeople");
                    if let AppError::Api { body, .. } = &mut changed {
                        "The people linked to this provider changed after you looked. \
                         Check who loses their link now, then try again."
                            .clone_into(&mut body.message);
                    }
                    return Ok(Err(changed));
                }
            }
            // Removing a provider always needs it (`SaveChecks::needs_proof`).
            if checks.needs_proof() && current.session.confirmed_until <= now {
                return Ok(Err(AppError::confirm_required()));
            }
            let (_, changes) = super::admin::save_sign_in(
                &tx,
                st.keys(),
                &SaveContext {
                    current: &current,
                    ip: &ip,
                    action: "sso.provider_removed",
                    now,
                },
                &cfg,
                &before,
                &checks,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok((view, changes.forget)))
        })
        .await??;
    super::admin::after_sign_in_saved(&state, &forget).await?;
    Ok(Json(view))
}

// ---------------------------------------------------------------------------
// Remove Link
// ---------------------------------------------------------------------------

/// Remove one person's link to a provider. They are kept (with their mail,
/// contacts and settings) and show as not linked, so they can be allowed to
/// re-link later; their single sign-on sessions and pending sign-ins through
/// this provider end now. Needs a fresh "Confirm It Is You". Recorded as
/// `sso.link_removed`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/people/{userId}/remove-link",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("userId" = String, Path, description = "Person id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Removed; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider or person", body = ApiError),
        (status = 409, description = "`conflict`: this person is not linked to this provider, it is your own link, or, as an administrator through a provider's group, that of an administrator who is not", body = ApiError),
    )
)]
pub async fn remove_link(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, user_id)): Path<(String, String)>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    // Removing a link is the first step of linking someone to another identity
    // (security review H1): refused to the recovery sign-in.
    super::admin::refuse_from_recovery(&current, "single sign-on links")?;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let ip = ip.to_string();
    let st = state.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if target.id == current.session.user.id {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "You cannot remove your own link. Ask another administrator.",
                )));
            }
            if store::out_of_group_reach(&tx, current.session.user.id, &target)? {
                return Ok(Err(super::admin::group_administrator_refused()));
            }
            let Some(ended) = store::remove_sso_link(&tx, &p.public_id, target.id, false, now)?
            else {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "This person is not linked to this provider.",
                )));
            };
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.link_removed",
                serde_json::json!({
                    "provider": p.slug,
                    "target": target.email,
                    "targetId": target.public_id,
                    "sessionsEnded": ended,
                    "administratorTaken":
                        target.sso_admin_provider.as_deref() == Some(p.public_id.as_str()),
                }),
                now,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

// ---------------------------------------------------------------------------
// Add Person
// ---------------------------------------------------------------------------

/// A person to add.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddPersonInput {
    /// Their full name. 1–100 characters.
    pub name: String,
    /// The address the provider sends for them: ASCII only.
    pub email: String,
}

fn field_error(field: &str, code: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// The name and normalised address of a person to add, or the field errors.
fn person_to_add(body: &AddPersonInput) -> Result<(String, String), Vec<FieldError>> {
    let mut fields = Vec::new();
    let name = body.name.trim();
    if name.is_empty() {
        fields.push(field_error("name", "required", "Enter a name."));
    } else if name.chars().count() > 100 {
        fields.push(field_error(
            "name",
            "too_long",
            "Use at most 100 characters.",
        ));
    } else if name.chars().any(char::is_control) {
        fields.push(field_error("name", "invalid", "Remove control characters."));
    }
    let raw = body.email.trim();
    let email = if raw.is_empty() {
        fields.push(field_error("email", "required", "Enter an email address."));
        None
    } else if !raw.is_ascii() {
        fields.push(field_error(
            "email",
            "not_ascii",
            "Use an address without accented letters. Single sign-on accepts plain addresses only.",
        ));
        None
    } else if let Some(e) = normalize_email(raw).filter(|e| is_ascii_email(e)) {
        Some(e)
    } else {
        fields.push(field_error(
            "email",
            "invalid",
            "Enter an email address like name@example.com.",
        ));
        None
    };
    match email {
        Some(email) if fields.is_empty() => Ok((name.to_owned(), email)),
        _ => Err(fields),
    }
}

/// Add a person for a provider set to "Only People An Administrator Has
/// Added". Records an invitation: they can sign in once through this provider
/// within 7 days with this address, if the provider sends it in the `email`
/// claim, marked verified (`email_verified: true`) unless the provider's "require
/// verified email" is off. That sign-in creates their account (never an administrator) and links it. Nobody is created before.
/// Refused when someone already has the address or it was already added for
/// this provider (`422`). Needs a fresh "Confirm It Is You"; refused from the
/// recovery sign-in. Recorded as `sso.person_added`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/invitations",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`")),
    request_body = AddPersonInput,
    responses(
        (status = 200, description = "Added; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 409, description = "`conflict`: the provider creates accounts automatically", body = ApiError),
        (status = 422, description = "`validation_failed` (`name`, `email`)", body = ApiError),
    )
)]
pub async fn add_person(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(provider_id): Path<String>,
    ApiJson(body): ApiJson<AddPersonInput>,
) -> ApiResult<Json<SingleSignOnAdminResponse>> {
    let now = state.clock().now();
    super::admin::refuse_from_recovery(&current, "who may sign in with single sign-on")?;
    super::account::require_proof(&current, now)?;
    let public_id = super::admin::new_public_id()?;
    let ip = ip.to_string();
    let st = state.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(p) = provider(&tx, &provider_id)? else {
                return Ok(Err(not_found("provider")));
            };
            if p.new_people != NewPeoplePolicy::AdministratorAddedOnly {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "This provider creates accounts automatically; nobody needs to be added.",
                )));
            }
            let (name, email) = match person_to_add(&body) {
                Ok(v) => v,
                Err(fields) => return Ok(Err(AppError::validation(fields))),
            };
            store::delete_orphan_provisional_people(&tx, now)?;
            let invitation = match store::add_sso_invitation(
                &tx,
                &p,
                &public_id,
                &email,
                &name,
                &current.session.user,
                now,
            )? {
                Ok(i) => i,
                Err(InvitationRefused::EmailTaken) => {
                    return Ok(Err(AppError::validation(vec![field_error(
                        "email",
                        "taken",
                        "Someone already has this address. If their link was removed, use \
                         Allow Re-Link instead.",
                    )])));
                }
                Err(InvitationRefused::AlreadyAdded) => {
                    return Ok(Err(AppError::validation(vec![field_error(
                        "email",
                        "already_added",
                        "This address was already added and has not signed in yet.",
                    )])));
                }
            };
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.person_added",
                serde_json::json!({
                    "provider": p.slug,
                    "target": invitation.email,
                    "invitationId": invitation.public_id,
                    "expiresAt": invitation.expires_at,
                }),
                now,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

/// Cancel adding a person who has not signed in yet. It only takes access
/// away, so it needs no "Confirm It Is You". No real person is deleted: when
/// their first sign-in is waiting for its second step, the provisional person it
/// made (never a person anyone could sign in to) is deleted with its pending
/// sign-in. Recorded as `sso.person_add_cancelled`.
#[utoipa::path(
    post,
    path = "/admin/single-sign-on/providers/{providerId}/invitations/{invitationId}/cancel",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("providerId" = String, Path, description = "Provider id from `GET /admin/single-sign-on`"),
        ("invitationId" = String, Path, description = "Invitation id from `GET /admin/single-sign-on`"),
    ),
    responses(
        (status = 200, description = "Cancelled; the page afterwards", body = SingleSignOnAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such provider", body = ApiError),
        (status = 409, description = "`conflict`: no such invitation on this provider (used, expired or cancelled)", body = ApiError),
    )
)]
pub async fn cancel_person(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((provider_id, invitation_id)): Path<(String, String)>,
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
            let Some(invitation) =
                store::cancel_sso_invitation(&tx, &p.public_id, &invitation_id, now)?
            else {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "This person is not waiting to sign in: they signed in, or it expired or \
                     was cancelled.",
                )));
            };
            audit_admin(
                &tx,
                &current,
                &ip,
                "sso.person_add_cancelled",
                serde_json::json!({
                    "provider": p.slug,
                    "target": invitation.email,
                    "invitationId": invitation.public_id,
                }),
                now,
            )?;
            let view = page(&tx, &st, now, &current.session.method)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}
