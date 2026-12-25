//! Administration: general settings, sign-in methods, mail server, two-step
//! verification, audit log.
//!
//! Every change is validated with the same rules as setup, applied in one
//! transaction, and recorded in the audit log (without secrets: only whether a
//! secret was replaced or removed).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::collections::BTreeSet;

use axum::{
    extract::{RawQuery, State},
    http::StatusCode,
    Json,
};
use serde::Serialize;
use utoipa::{IntoParams, ToSchema};
use wemailit_sql::Conn as Connection;

use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use crate::crypto::{b64url, random_bytes, Keyring};
use crate::settings::{
    slugify, validate_mail_server, validate_sign_in, Errors, FieldError, GeneralSettings,
    LocalAccountsSettings, MailAccess, MailServer, MailServerInput, MailServerView,
    MailboxLoginSettings, MailboxServerChoice, SecretChange, SignInConfig, SignInMethodsInput,
    SignInMethodsView, SingleSignOnView, SsoProvider, SsoProviderView,
};
use crate::store::{self, AuditEntry, NewAudit, StoredProvider, StoredSignIn};
use crate::AppState;

/// A new random public id (16 base64url characters, 96 bits).
///
/// # Errors
///
/// Random number generator failure.
pub fn new_public_id() -> anyhow::Result<String> {
    Ok(b64url(&random_bytes::<12>()?))
}

fn unique_slug(base: &str, taken: &mut BTreeSet<String>) -> String {
    if taken.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut i = 2u32;
    loop {
        let s = format!("{base}-{i}");
        if taken.insert(s.clone()) {
            return s;
        }
        i += 1;
    }
}

/// How many people who lost the administrator role one audit entry names.
const GROUP_AUDIT_TARGETS: usize = 100;

/// What [`apply_sign_in`] changed about providers.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderChanges {
    /// Ids of new providers.
    pub added: Vec<String>,
    /// Ids of removed providers.
    pub removed: Vec<String>,
    /// Ids of providers whose client secret was replaced.
    pub secrets_replaced: Vec<String>,
    /// Ids of providers whose issuer (where the secret is sent) changed.
    pub issuer_changed: Vec<String>,
    /// Ids of providers whose client id changed.
    pub client_id_changed: Vec<String>,
    /// Single sign-on identity links deleted because a provider's issuer or client
    /// id changed, or the provider was removed. The people stay, but they cannot sign in with single sign-on
    /// until an administrator allows them to re-link on the Single Sign-On page:
    /// a new sign-in finds an existing person with their address and is refused
    /// (an existing person is never linked by email alone).
    pub identity_links_removed: usize,
    /// People who were administrators only through the administrators group of a
    /// provider that was removed, or whose group, issuer or client id changed.
    pub group_administrators_removed: usize,
    /// Who they were: their addresses, at most [`GROUP_AUDIT_TARGETS`].
    pub group_administrators: Vec<String>,
    /// Identity links that moved to the new spelling of an issuer that names the
    /// same issuer (only a trailing `/` differs).
    pub identity_links_moved: usize,
    /// Providers whose cached documents and sign-ins in progress must be dropped.
    #[serde(skip)]
    pub forget: Vec<String>,
}

/// Issuers compared for "did the address the secret goes to change": ignoring a
/// trailing `/`, which `/.well-known/openid-configuration` removal can drop.
pub(super) fn same_issuer(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Adds `resend_required` errors for existing providers whose issuer changes while
/// no new client secret is sent: a stored secret is never sent to a new address
/// unless the administrator enters it again. And `required` ones for those that
/// start to connect mailboxes by themselves without the administrator's word for
/// their addresses.
fn check_existing_providers(
    conn: &Connection,
    errors: &mut Errors,
    cfg: &SignInConfig,
) -> anyhow::Result<()> {
    let stored = store::providers(conn)?;
    for (i, p) in cfg.providers.iter().enumerate() {
        let Some(id) = &p.existing_id else {
            continue;
        };
        let Some(old) = stored.iter().find(|s| &s.public_id == id) else {
            continue;
        };
        if mail_becomes_automatic(old, p) {
            let field = format!("singleSignOn.providers[{i}]");
            crate::settings::require_trusted_addresses(errors, &field, p.mail_addresses_trusted);
        }
        if p.client_secret.is_some() {
            continue;
        }
        if !same_issuer(&old.issuer, &p.issuer)
            && store::secret_exists(conn, &store::sso_secret_name(id))?
        {
            errors.add(
                format!("singleSignOn.providers[{i}].clientSecret"),
                "resend_required",
                "The issuer changed. Enter the client secret again; the stored one is not sent to a new address.",
            );
        }
    }
    Ok(())
}

/// How many single sign-on identity links saving `cfg` would delete: those of
/// existing providers whose issuer (other than by a trailing `/`) or client id
/// changes, and those of providers that are removed.
fn identity_links_at_risk(conn: &Connection, cfg: &SignInConfig) -> anyhow::Result<i64> {
    let stored = store::providers(conn)?;
    let mut n = 0;
    for old in &stored {
        let kept = cfg
            .providers
            .iter()
            .find(|p| p.existing_id.as_deref() == Some(old.public_id.as_str()));
        let removes_links = match kept {
            None => true,
            Some(p) => !same_issuer(&old.issuer, &p.issuer) || old.client_id != p.client_id,
        };
        if removes_links {
            n += store::sso_identity_count(conn, &old.public_id)?;
        }
    }
    Ok(n)
}

/// Whether saving `cfg` changes who an existing provider lets in or how it reads
/// the address: its email claim, "require verified email" or who gets in, or whom
/// it makes an administrator (the administrators group), or lets it connect
/// mailboxes by itself. Such a change needs a fresh "Confirm It Is You".
fn provider_rules_changed(conn: &Connection, cfg: &SignInConfig) -> anyhow::Result<bool> {
    let stored = store::providers(conn)?;
    Ok(cfg.providers.iter().any(|p| {
        p.existing_id
            .as_ref()
            .and_then(|id| stored.iter().find(|s| &s.public_id == id))
            .is_some_and(|old| {
                old.email_claim != p.email_claim
                    || old.require_verified_email != p.require_verified_email
                    || old.new_people != p.new_people
                    || old.admin_group != p.admin_group
                    || old.users_group != p.users_group
                    || mail_becomes_automatic(old, p)
            })
    }))
}

/// Whether `p` lets `old` connect mailboxes by itself from now on: whoever the
/// provider says has an address then opens its mail.
fn mail_becomes_automatic(old: &StoredProvider, p: &SsoProvider) -> bool {
    p.mail_access == Some(MailAccess::Automatic) && old.mail_access != MailAccess::Automatic
}

/// Takes the administrator role from everyone who has it through the
/// administrators group of a stored provider that `cfg` removes, or whose group,
/// issuer or client id it changes: whoever is in the new group gets it at their
/// next sign-in. Returns the start of what changed: how many lost it, and who.
fn take_changed_groups(
    conn: &Connection,
    existing: &[StoredProvider],
    cfg: &SignInConfig,
) -> anyhow::Result<ProviderChanges> {
    let mut lost = Vec::new();
    for old in existing {
        if !cfg.providers.iter().any(|p| same_group_source(old, p)) {
            lost.extend(store::group_administrators(conn, &old.public_id)?);
            store::take_group_administrators(conn, &old.public_id, None)?;
        }
    }
    let group_administrators_removed = lost.len();
    lost.truncate(GROUP_AUDIT_TARGETS);
    Ok(ProviderChanges {
        group_administrators_removed,
        group_administrators: lost,
        ..ProviderChanges::default()
    })
}

/// Whether `p` is the stored provider `old` with the same administrators group
/// from the same place: its issuer and client id.
fn same_group_source(old: &StoredProvider, p: &SsoProvider) -> bool {
    p.admin_group == old.admin_group && same_source(old, p)
}

/// Whether `p` is the stored provider `old` with the same issuer and client id.
fn same_source(old: &StoredProvider, p: &SsoProvider) -> bool {
    p.existing_id.as_deref() == Some(old.public_id.as_str())
        && p.client_id == old.client_id
        && same_issuer(&old.issuer, &p.issuer)
}

/// Whether `p` leaves it as it is whether groups decide who gets in, which
/// group, and (when they do) who says who is in it.
fn same_entry_by_groups(stored: &[StoredProvider], p: &SsoProvider) -> bool {
    use crate::settings::NewPeoplePolicy::GroupMembers;
    let decides = p.new_people == GroupMembers;
    let old = stored
        .iter()
        .find(|old| p.existing_id.as_deref() == Some(old.public_id.as_str()));
    match old {
        Some(old) => {
            decides == (old.new_people == GroupMembers)
                && (p.users_group.is_none() || p.users_group == old.users_group)
                && (!decides || same_source(old, p))
        }
        None => !decides && p.users_group.is_none(),
    }
}

/// `409` when an administrator through a provider's group saves a provider that
/// would make administrators in a new way: one added with a group, a group set or
/// changed, or another issuer or client id for a provider with a group. Otherwise
/// they could keep the role after they leave the group, through a provider of
/// their own. Taking a group or a provider away is allowed. Whether groups decide
/// who gets in, and the users group, are not theirs to change either
/// ([`same_entry_by_groups`]).
pub(super) fn refuse_new_group(
    conn: &Connection,
    actor_id: i64,
    cfg: &SignInConfig,
) -> anyhow::Result<Option<AppError>> {
    let through_group =
        store::user_by_id(conn, actor_id)?.is_none_or(|a| a.sso_admin_provider.is_some());
    if !through_group {
        return Ok(None);
    }
    let stored = store::providers(conn)?;
    let new_group = cfg.providers.iter().any(|p| {
        !same_entry_by_groups(&stored, p)
            || (p.admin_group.is_some() && !stored.iter().any(|old| same_group_source(old, p)))
    });
    Ok(new_group.then(|| {
        AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "You are an administrator through a single sign-on group, so you cannot set or \
             change an administrators group, a users group or whether groups decide who \
             gets in, or the issuer or client ID of a provider that uses groups. Another \
             administrator can. Nothing was saved.",
        )
    }))
}

/// Where the provider's groups decide who gets in, sessions from before they did
/// last no longer than new ones.
fn shorten_group_sessions(
    conn: &Connection,
    p: &SsoProvider,
    public_id: &str,
    now: i64,
) -> anyhow::Result<()> {
    if p.new_people == crate::settings::NewPeoplePolicy::GroupMembers {
        store::shorten_method_sessions(
            conn,
            &store::session_method_sso(public_id),
            now + super::auth::GROUPS_ABSOLUTE,
        )?;
    }
    Ok(())
}

/// Saves validated sign-in settings and providers (inside the caller's transaction).
/// Providers not listed are deleted with their secrets. New client secrets are
/// encrypted under the current key.
///
/// # Errors
///
/// Database or crypto failures.
#[allow(clippy::too_many_lines)] // one provider after the other, in order
pub fn apply_sign_in(
    conn: &Connection,
    keys: &Keyring,
    cfg: &SignInConfig,
    now: i64,
) -> anyhow::Result<ProviderChanges> {
    store::put_sign_in(
        conn,
        &StoredSignIn {
            local: cfg.local.clone(),
            mailbox: cfg.mailbox.clone(),
            sso_enabled: cfg.sso_enabled,
            sso_allow_administrators: cfg.sso_allow_administrators,
        },
        now,
    )?;
    let existing = store::providers(conn)?;
    let keep: BTreeSet<&str> = cfg
        .providers
        .iter()
        .filter_map(|p| p.existing_id.as_deref())
        .collect();
    let mut changes = take_changed_groups(conn, &existing, cfg)?;
    let mut taken = BTreeSet::new();
    for p in &existing {
        if keep.contains(p.public_id.as_str()) {
            taken.insert(p.slug.clone());
        } else {
            // Its links could never match again; the caller has made sure the
            // administrator accepted losing them (`removeIdentityLinks`).
            changes.identity_links_removed += store::delete_provider(conn, &p.public_id)?;
            changes.removed.push(p.public_id.clone());
            changes.forget.push(p.public_id.clone());
        }
    }
    for (position, p) in cfg.providers.iter().enumerate() {
        let (public_id, slug) = if let Some(id) = &p.existing_id {
            let old = existing
                .iter()
                .find(|e| &e.public_id == id)
                .ok_or_else(|| anyhow::anyhow!("provider {id} vanished"))?;
            // The same normalisation as for "is the secret sent somewhere else":
            // a trailing `/` alone does not make another issuer.
            let issuer_changed = !same_issuer(&old.issuer, &p.issuer);
            let client_changed = old.client_id != p.client_id;
            if issuer_changed {
                changes.issuer_changed.push(id.clone());
            }
            if client_changed {
                changes.client_id_changed.push(id.clone());
            }
            if issuer_changed || client_changed {
                // Identities issued under the old issuer or client id no longer
                // name anyone here. The caller has made sure the administrator
                // accepted this (`removeIdentityLinks`). Permissions to re-link
                // given under the old values are withdrawn by the database.
                changes.identity_links_removed += store::delete_sso_identities(conn, id, now)?;
                store::mark_provider_identity_changed(
                    conn,
                    id,
                    issuer_changed,
                    client_changed,
                    now,
                )?;
            } else if old.issuer != p.issuer {
                // Same issuer, other spelling: the links follow it.
                changes.identity_links_moved +=
                    store::rename_sso_identity_issuer(conn, id, &old.issuer, &p.issuer)?;
            }
            if old.issuer != p.issuer || client_changed || old.private_network != p.private_network
            {
                changes.forget.push(id.clone());
            }
            (id.clone(), old.slug.clone())
        } else {
            let id = new_public_id()?;
            changes.added.push(id.clone());
            (id, unique_slug(&slugify(&p.button_name), &mut taken))
        };
        store::upsert_provider(
            conn,
            &StoredProvider {
                public_id: public_id.clone(),
                slug,
                provider_type: p.provider_type,
                button_name: p.button_name.clone(),
                issuer: p.issuer.clone(),
                client_id: p.client_id.clone(),
                scopes: p.scopes.clone(),
                email_claim: p.email_claim.clone(),
                admin_group: p.admin_group.clone(),
                users_group: p.users_group.clone(),
                new_people: p.new_people,
                require_verified_email: p.require_verified_email,
                private_network: p.private_network,
                mail_access: p
                    .mail_access
                    .or_else(|| {
                        existing
                            .iter()
                            .find(|e| e.public_id == public_id)
                            .map(|e| e.mail_access)
                    })
                    .unwrap_or_default(),
                mail_automatic_since: None, // kept by the database
            },
            i64::try_from(position)?,
            now,
        )?;
        shorten_group_sessions(conn, p, &public_id, now)?;
        if let Some(secret) = &p.client_secret {
            let name = store::sso_secret_name(&public_id);
            store::put_secret(
                conn,
                &name,
                &keys.seal(&name, secret.expose().as_bytes())?,
                now,
            )?;
            if p.existing_id.is_some() {
                changes.secrets_replaced.push(public_id);
            }
        }
    }
    Ok(changes)
}

/// Saves (or, with `None`, removes) the mail server inside the caller's transaction.
///
/// # Errors
///
/// Database or crypto failures.
pub fn apply_mail_server(
    conn: &Connection,
    keys: &Keyring,
    mail: Option<&(MailServer, SecretChange)>,
    private_network: bool,
    now: i64,
) -> anyhow::Result<()> {
    match mail {
        None => store::delete_mail_server(conn),
        Some((m, change)) => {
            store::put_mail_server(conn, m, now)?;
            store::set_mail_server_private_network(conn, private_network)?;
            match change {
                SecretChange::Keep => {}
                SecretChange::Remove => store::delete_secret(conn, store::MAILCOW_API_KEY)?,
                SecretChange::Set(k) => store::put_secret(
                    conn,
                    store::MAILCOW_API_KEY,
                    &keys.seal(store::MAILCOW_API_KEY, k.expose().as_bytes())?,
                    now,
                )?,
            }
            Ok(())
        }
    }
}

pub(super) fn sign_in_view(conn: &Connection) -> anyhow::Result<SignInMethodsView> {
    let stored = store::sign_in(conn)?.unwrap_or(StoredSignIn {
        local: LocalAccountsSettings {
            enabled: false,
            self_registration: false,
            self_registration_domains: Vec::new(),
            two_step_policy: crate::settings::TwoStepPolicy::default(),
        },
        mailbox: MailboxLoginSettings {
            enabled: false,
            server: MailboxServerChoice::MailServer,
            custom_imap: None,
            allowed_domains: Vec::new(),
            auto_add_mailbox: true,
        },
        sso_enabled: false,
        sso_allow_administrators: false,
    });
    let providers = store::providers(conn)?
        .into_iter()
        .map(|p| {
            Ok(SsoProviderView {
                client_secret_set: store::secret_exists(
                    conn,
                    &store::sso_secret_name(&p.public_id),
                )?,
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
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(SignInMethodsView {
        local_accounts: stored.local,
        mailbox_login: stored.mailbox,
        single_sign_on: SingleSignOnView {
            enabled: stored.sso_enabled,
            providers,
            allow_administrators: stored.sso_allow_administrators,
        },
    })
}

fn mail_server_view(conn: &Connection) -> anyhow::Result<Option<MailServerView>> {
    let private_network = store::mail_server_private_network(conn)?;
    Ok(match store::mail_server(conn)? {
        None => None,
        Some(MailServer::Mailcow { host }) => Some(MailServerView::Mailcow {
            host,
            api_key_set: store::secret_exists(conn, store::MAILCOW_API_KEY)?,
            private_network,
        }),
        Some(MailServer::Other {
            imap,
            smtp,
            sieve_host,
            dav_url,
        }) => Some(MailServerView::Other {
            imap,
            smtp,
            sieve_host,
            dav_url,
            private_network,
        }),
    })
}

/// Which servers vouch for mail access: the IMAP server that checks Mailbox
/// Login passwords, and the Mail Server's IMAP server that stored mail passwords
/// were checked against (fingerprints).
#[derive(Debug, Clone, PartialEq, Eq)]
struct MailTrust {
    verifier: Option<String>,
    mail_imap: Option<String>,
    /// The Mail Server's separate filter host (lower case), which also gets
    /// the stored mail passwords.
    mail_filters: Option<String>,
}

fn mail_trust(conn: &Connection) -> anyhow::Result<MailTrust> {
    let server = store::mail_server(conn)?;
    let sign_in = store::sign_in(conn)?;
    Ok(MailTrust {
        verifier: crate::mail::verifier_fingerprint(
            server.as_ref(),
            sign_in.as_ref().map(|s| &s.mailbox),
        ),
        mail_imap: server
            .as_ref()
            .map(|s| crate::mail::mail_server_endpoints(s).0.fingerprint()),
        mail_filters: server
            .as_ref()
            .and_then(crate::mail::mail_filter_server)
            .map(|f| filter_host_key(&f.host)),
    })
}

/// A filter host as compared: lower case, without a trailing dot.
fn filter_host_key(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Inside the caller's transaction, withdraws what servers that no longer vouch
/// vouched for: when the server that checks Mailbox Login passwords changed,
/// every Mailbox Login session ends and the stored mail passwords checked against
/// the old one are deleted; when the Mail Server changed, the stored passwords
/// checked against the old one are deleted; when only the Mail Server's
/// separate filter host changed (Sieve Host, which the stored passwords are also
/// sent to), the stored passwords checked against the Mail Server are deleted
/// too, so they are never sent to the new host before the person signs in
/// again. Recorded in the audit log with the counts. Returns the counts (`None`
/// if nothing changed).
fn withdraw_old_trust(
    conn: &Connection,
    before: &MailTrust,
    after: &MailTrust,
    current: &CurrentSession,
    ip: &str,
    now: i64,
) -> anyhow::Result<Option<serde_json::Value>> {
    let verifier_changed = before.verifier != after.verifier;
    let mail_server_changed = before.mail_imap != after.mail_imap;
    let filter_server_changed = before.mail_filters != after.mail_filters;
    if !verifier_changed && !mail_server_changed && !filter_server_changed {
        return Ok(None);
    }
    let mut sessions = 0;
    let mut passwords = 0;
    if verifier_changed {
        sessions = store::delete_method_sessions(conn, store::SESSION_METHOD_MAILBOX, false, &[])?;
        if let Some(old) = &before.verifier {
            passwords += store::delete_mail_secrets_verified_at(conn, old)?;
        }
    }
    if let (true, Some(old)) = (
        mail_server_changed || filter_server_changed,
        &before.mail_imap,
    ) {
        passwords += store::delete_mail_secrets_verified_at(conn, old)?;
    }
    let details = serde_json::json!({
        "verifierChanged": verifier_changed,
        "mailServerChanged": mail_server_changed,
        "filterServerChanged": filter_server_changed,
        "mailboxSessionsEnded": sessions,
        "mailPasswordsDeleted": passwords,
    });
    audit_admin(
        conn,
        current,
        ip,
        "mail.trust_withdrawn",
        details.clone(),
        now,
    )?;
    Ok(Some(details))
}

/// After a change that may have ended pending sign-ins (Mailbox Login sign-ins
/// when the server that checks their passwords changed, a method turned off):
/// drops the mailbox passwords that were waiting for them at once, instead of at
/// the next timed sweep.
pub(super) async fn drop_orphaned_mailbox_passwords(state: &AppState) {
    if let Err(e) = super::two_step::sweep_deferred_mailboxes(state).await {
        tracing::warn!(error = %e, "dropping waiting mailbox passwords failed");
    }
}

/// `409`: see [`store::out_of_group_reach`].
pub(super) const OUT_OF_GROUP_REACH: &str = "You are an administrator through a single sign-on \
     group, so you cannot do this for an administrator who is not. Nothing changed.";

pub(super) fn group_administrator_refused() -> AppError {
    AppError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        OUT_OF_GROUP_REACH,
    )
}

/// Refuses a change that affects whose mail can be read, or who can sign in as
/// whom, from a recovery session.
pub(super) fn refuse_from_recovery(current: &CurrentSession, what: &str) -> Result<(), AppError> {
    if current.session.kind == store::SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            format!(
                "The recovery sign-in cannot change {what}. Sign in normally with your \
                 WeMailIt password to change it."
            ),
        ));
    }
    Ok(())
}

pub(super) fn audit_admin(
    conn: &Connection,
    current: &CurrentSession,
    ip: &str,
    action: &str,
    details: serde_json::Value,
    now: i64,
) -> anyhow::Result<()> {
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(current.session.user.id),
            actor: &current.session.user.email,
            action,
            client_ip: Some(ip),
            details,
        },
        now,
    )
}

// ---------------------------------------------------------------------------
// General
// ---------------------------------------------------------------------------

/// Server-wide language and theme defaults.
#[utoipa::path(
    get,
    path = "/admin/settings/general",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "General settings", body = GeneralSettings),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_general(State(state): State<AppState>) -> ApiResult<Json<GeneralSettings>> {
    Ok(Json(state.db().call(|c| store::general(c)).await?))
}

/// Change the language and theme defaults.
#[utoipa::path(
    put,
    path = "/admin/settings/general",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = GeneralSettingsUpdate,
    responses(
        (status = 200, description = "Saved", body = GeneralSettings),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
    )
)]
pub async fn put_general(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(update): ApiJson<GeneralSettingsUpdate>,
) -> ApiResult<Json<GeneralSettings>> {
    let now = state.clock().now();
    let ip = ip.to_string();
    let body = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Left out, Send And Wake Mail While People Are Signed Out keeps
            // its stored value (an older page never switches it back on).
            let stored = store::general(&tx)?;
            let body = GeneralSettings {
                language: update.language,
                theme: update.theme,
                send_while_away: update.send_while_away.unwrap_or(stored.send_while_away),
            };
            store::put_general(&tx, &body, now)?;
            audit_admin(
                &tx,
                &current,
                &ip,
                "settings.general.updated",
                serde_json::to_value(body)?,
                now,
            )?;
            tx.commit()?;
            Ok(body)
        })
        .await?;
    Ok(Json(body))
}

/// The body of `PUT /admin/settings/general`.
#[derive(Debug, Clone, Copy, serde::Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneralSettingsUpdate {
    /// Default language. Default `en-US`.
    #[serde(default)]
    pub language: crate::settings::Language,
    /// Default theme. Default `system`.
    #[serde(default)]
    pub theme: crate::settings::Theme,
    /// Send And Wake Mail While People Are Signed Out (D31). Left out: the
    /// stored value is kept.
    #[serde(default)]
    pub send_while_away: Option<bool>,
}

// ---------------------------------------------------------------------------
// Sign-in methods
// ---------------------------------------------------------------------------

/// The sign-in method configuration. Secrets are reported only as
/// `clientSecretSet`.
#[utoipa::path(
    get,
    path = "/admin/settings/sign-in",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Sign-in methods", body = SignInMethodsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_sign_in(State(state): State<AppState>) -> ApiResult<Json<SignInMethodsView>> {
    Ok(Json(state.db().call(|c| sign_in_view(c)).await?))
}

/// Replace the sign-in method configuration.
///
/// Providers are matched by `id`: listed ids are updated (omit `clientSecret` to
/// keep the stored one, unless the issuer changes: then the secret must be sent
/// again, otherwise `422` with code `resend_required` on `clientSecret`), entries
/// without `id` are added (secret required), and stored providers not listed are
/// deleted. A provider's slug, and so its redirect URL, never changes after it is
/// created.
///
/// Turning a method off ends the sessions signed in with it (except recovery
/// sessions and the caller's own session); so does removing an SSO provider,
/// which also ends the caller's own session if it came from that provider.
///
/// Changing `localAccounts.twoStepPolicy`, turning on
/// `singleSignOn.allowAdministrators`, changing an existing provider's issuer
/// (a trailing `/` alone does not count), `clientId`, `emailClaim`,
/// `requireVerifiedEmail` or `newPeople`, turning on a provider's
/// `privateNetwork`, adding a provider or removing one, turning Mailbox Login on, or
/// changing the server that checks its passwords (another custom IMAP server, or
/// switching between that and the mail server) needs a fresh "Confirm It
/// Is You" (`POST /account/confirm`); otherwise `403 confirm_required` and nothing
/// is saved. These are the same rules as on the Single Sign-On page's routes,
/// checked after the `409` below as there. A stricter policy applies from each
/// person's next sign-in: sessions already open are not ended. Changing a
/// provider's `emailClaim` withdraws its permissions to re-link.
///
/// Changing an existing provider's issuer (a trailing `/` alone does not count)
/// or client id deletes its single sign-on identity links and ends every single
/// sign-on session, and withdraws its permissions to re-link. The people stay but
/// cannot sign in with single sign-on until an administrator allows them to
/// re-link (`/admin/single-sign-on`). Removing a provider deletes its links too
/// (its people cannot be re-linked to another provider). Such a change is refused
/// with `409 conflict`, saying how many links it would remove, unless
/// `singleSignOn.removeIdentityLinks` is `true`.
///
/// An existing provider may carry the `version` it had on `GET
/// /admin/single-sign-on` when the settings were read: if that provider (or
/// "Allow Administrators") changed since, the save is refused with `409
/// conflict` before anything else is checked, and nothing is saved. Without a
/// `version` the provider is saved as sent, as before.
#[utoipa::path(
    put,
    path = "/admin/settings/sign-in",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = SignInMethodsInput,
    responses(
        (status = 200, description = "Saved", body = SignInMethodsView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in when anything of single sign-on or Mailbox Login other than turning it off would change), `csrf_rejected`, or `confirm_required` (the two-step policy changes, administrators are let in through single sign-on, a provider is added or removed, a provider's issuer, client id, email claim, verified-email rule or who gets in changes, its private network setting is turned on, Mailbox Login is turned on, or the server that checks Mailbox Login passwords changes)", body = ApiError),
        (status = 409, description = "`conflict`: a provider sent with a `version` was changed since (nothing was saved), or the change (an issuer or client id change, or a provider removed) would remove single sign-on identity links (the message says how many) and `singleSignOn.removeIdentityLinks` is not `true`; nothing was saved", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: every check before anything is saved, in order
pub async fn put_sign_in(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<SignInMethodsInput>,
) -> ApiResult<Json<SignInMethodsView>> {
    let now = state.clock().now();
    let st = state.clone();
    let ip = ip.to_string();
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let before = sign_in_view(&tx)?;
            // A provider sent with the `version` it had when the settings were
            // read: if someone changed it since, saving would silently undo that.
            let stored = store::providers(&tx)?;
            let outdated = body.single_sign_on.providers.iter().any(|p| {
                let (Some(id), Some(version)) = (&p.id, &p.version) else {
                    return false;
                };
                stored.iter().any(|old| {
                    &old.public_id == id
                        && *version
                            != super::sso_admin::provider_version(
                                old,
                                before.single_sign_on.allow_administrators,
                            )
                })
            });
            if outdated {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    super::sso_admin::STALE_PROVIDER,
                )));
            }
            // A form that does not know the users group must not remove it.
            let mut body = body;
            for p in &mut body.single_sign_on.providers {
                if p.users_group.is_none() {
                    p.users_group = stored
                        .iter()
                        .find(|old| p.id.as_deref() == Some(old.public_id.as_str()))
                        .and_then(|old| old.users_group.clone());
                }
            }
            let cfg = match validate_save(&tx, &body)? {
                Ok(cfg) => cfg,
                Err(fields) => return Ok(Err(AppError::validation(fields))),
            };
            if let Some(refused) = refuse_new_group(&tx, current.session.user.id, &cfg)? {
                return Ok(Err(refused));
            }
            let checks = save_checks(&tx, &before, &cfg)?;
            // Changing a provider's issuer or client id, or removing it, deletes
            // its identity links, and those people cannot sign in with single
            // sign-on until an administrator allows them to re-link (not at all
            // for a removed provider). Only with an explicit acknowledgement.
            if checks.links_at_risk > 0 && !body.single_sign_on.remove_identity_links {
                return Ok(Err(links_conflict(
                    checks.links_at_risk,
                    "singleSignOn.removeIdentityLinks",
                )));
            }
            // Mailbox Login decides whose mail a sign-in opens: from a recovery
            // session it can only be turned off, nothing else (proof or not, so
            // this answers first).
            let mut turned_off = before.mailbox_login.clone();
            turned_off.enabled = false;
            if cfg.mailbox != before.mailbox_login && cfg.mailbox != turned_off {
                if let Err(refused) =
                    refuse_from_recovery(&current, "Mailbox Login (except turning it off)")
                {
                    return Ok(Err(refused));
                }
            }
            // Single sign-on decides who can sign in as whom: from a recovery
            // session nothing of it may change (owner's decision, 2026-12-05,
            // security review H1): not single sign-on on or off, "Allow
            // Administrators", a provider added, removed or changed, nor a
            // client secret. Checked again after saving, below.
            if recovery_changes_single_sign_on(&before, &cfg, &checks) {
                if let Err(refused) = refuse_from_recovery(&current, "single sign-on") {
                    return Ok(Err(refused));
                }
            }
            // Who must use two-step verification, letting administrators in through
            // single sign-on, which providers exist, how a provider recognises
            // people, whom it lets in and where it may connect, and whose mail a
            // Mailbox Login opens are security decisions: they need a fresh
            // "Confirm It Is You" in this session (the same decision, checked in
            // the same order after the `409`, as the Single Sign-On page's routes).
            let recovery = current.session.kind == store::SessionKind::Recovery;
            if (checks.needs_proof() || (recovery && checks.policy_changed))
                && current.session.confirmed_until <= now
            {
                return Ok(Err(AppError::confirm_required()));
            }
            let (after, changes) = save_sign_in(
                &tx,
                st.keys(),
                &SaveContext {
                    current: &current,
                    ip: &ip,
                    action: "settings.sign_in.updated",
                    now,
                },
                &cfg,
                &before,
                &checks,
            )?;
            // The backstop of the check above: from a recovery session the
            // saved single sign-on must be exactly what it was, or nothing is
            // saved (the transaction is not committed).
            if after.single_sign_on != before.single_sign_on {
                if let Err(refused) = refuse_from_recovery(&current, "single sign-on") {
                    return Ok(Err(refused));
                }
            }
            tx.commit()?;
            Ok(Ok((after, changes.forget)))
        })
        .await?;
    let (result, forget) = result?;
    after_sign_in_saved(&state, &forget).await?;
    Ok(Json(result))
}

/// Whether saving `cfg` would change anything of single sign-on: on or off,
/// "Allow Administrators", a provider added or removed, any stored setting of
/// a provider, or a new client secret. A recovery session may change none of
/// it.
fn recovery_changes_single_sign_on(
    before: &SignInMethodsView,
    cfg: &SignInConfig,
    checks: &SaveChecks,
) -> bool {
    let sso = &before.single_sign_on;
    let provider_changed = cfg.providers.iter().any(|p| {
        p.client_secret.is_some()
            || !sso.providers.iter().any(|old| {
                p.existing_id.as_deref() == Some(old.id.as_str())
                    && p.provider_type == old.provider_type
                    && p.button_name == old.button_name
                    && p.issuer == old.issuer
                    && p.client_id == old.client_id
                    && p.scopes == old.scopes
                    && p.email_claim == old.email_claim
                    && p.admin_group == old.admin_group
                    && p.users_group == old.users_group
                    && p.new_people == old.new_people
                    && p.require_verified_email == old.require_verified_email
                    && p.private_network == old.private_network
                    && p.mail_access.is_none_or(|m| m == old.mail_access)
            })
    });
    cfg.sso_enabled != sso.enabled
        || cfg.sso_allow_administrators != sso.allow_administrators
        || cfg.providers.len() != sso.providers.len()
        || checks.provider_added
        || checks.provider_removed
        || provider_changed
}

/// After sign-in settings were saved: drops what was cached for changed or
/// removed providers, refreshes the mail connect policy (Mailbox Login's custom
/// IMAP server is part of it) and the mailbox passwords no sign-in waits for.
pub(super) async fn after_sign_in_saved(state: &AppState, forget: &[String]) -> ApiResult<()> {
    for id in forget {
        state.oidc().forget_provider(id);
    }
    state.refresh_mail_policy().await?;
    drop_orphaned_mailbox_passwords(state).await;
    Ok(())
}

/// Validates sign-in settings to save: the configuration, or the field errors
/// (paths without a leading dot; problems of the whole form under
/// `signInMethods`). Includes the "send the client secret again" rule.
pub(super) fn validate_save(
    conn: &Connection,
    body: &SignInMethodsInput,
) -> anyhow::Result<Result<SignInConfig, Vec<FieldError>>> {
    let mail_configured = store::mail_server(conn)?.is_some();
    let existing: Vec<String> = store::providers(conn)?
        .into_iter()
        .map(|p| p.public_id)
        .collect();
    let mut errors = Errors::default();
    let cfg = validate_sign_in(&mut errors, "", body, mail_configured, &existing);
    check_existing_providers(conn, &mut errors, &cfg)?;
    if errors.is_empty() {
        return Ok(Ok(cfg));
    }
    Ok(Err(errors
        .into_vec()
        .into_iter()
        .map(|mut f| {
            f.field = f.field.trim_start_matches('.').to_owned();
            if f.field.is_empty() {
                "signInMethods".clone_into(&mut f.field);
            }
            f
        })
        .collect()))
}

/// What saving validated sign-in settings would need and do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // one answer per question the save asks
pub(super) struct SaveChecks {
    /// The two-step policy changes.
    pub policy_changed: bool,
    /// It changes so that fewer people must use two-step verification.
    pub policy_loosened: bool,
    /// Administrators are let in through single sign-on (turned on).
    pub admins_allowed_now: bool,
    /// An existing provider's email claim, verified-email rule or who gets in
    /// changes.
    pub rules_changed: bool,
    /// An existing provider's issuer (a trailing `/` alone does not count) or
    /// client id changes.
    pub identity_changed: bool,
    /// An existing provider is set to be on a private network (turned on).
    pub private_network_on: bool,
    /// A stored provider is removed.
    pub provider_removed: bool,
    /// A provider is added.
    pub provider_added: bool,
    /// Mailbox Login is turned on, or (while on) the server that checks its
    /// passwords changes ([`crate::mail::verifier_fingerprint`]).
    pub mailbox_verifier_changed: bool,
    /// Identity links the save deletes.
    pub links_at_risk: i64,
}

impl SaveChecks {
    /// Whether the save needs a fresh "Confirm It Is You". The one decision for
    /// every route that saves sign-in settings (`PUT /admin/settings/sign-in`,
    /// Change Provider, Remove Provider): fewer people who must use two-step
    /// verification (more needs none),
    /// letting administrators in, who a provider lets in and how it recognises
    /// them (its issuer, client id, email claim, verified-email rule, who gets
    /// in), where WeMailIt may connect (private network), which providers
    /// exist at all (added or removed), and whose mail a Mailbox Login opens
    /// (turning it on, or another server checking its passwords). First Time
    /// Setup does not come here.
    pub fn needs_proof(&self) -> bool {
        self.policy_loosened
            || self.admins_allowed_now
            || self.rules_changed
            || self.identity_changed
            || self.private_network_on
            || self.provider_removed
            || self.provider_added
            || self.mailbox_verifier_changed
    }
}

/// Whether Mailbox Login is turned on, or stays on with another server checking
/// its passwords: such a change decides whose mail a sign-in opens, so it needs
/// a fresh "Confirm It Is You". Turning it off, or changing only its domains or
/// whether it adds the mailbox, does not.
pub(super) fn mailbox_verifier_changed(
    server_before: Option<&MailServer>,
    before: &MailboxLoginSettings,
    server_after: Option<&MailServer>,
    after: &MailboxLoginSettings,
) -> bool {
    after.enabled
        && (!before.enabled
            || crate::mail::verifier_fingerprint(server_before, Some(before))
                != crate::mail::verifier_fingerprint(server_after, Some(after)))
}

pub(super) fn save_checks(
    conn: &Connection,
    before: &SignInMethodsView,
    cfg: &SignInConfig,
) -> anyhow::Result<SaveChecks> {
    let stored = store::providers(conn)?;
    let kept = |old: &StoredProvider| {
        cfg.providers
            .iter()
            .find(|p| p.existing_id.as_deref() == Some(old.public_id.as_str()))
    };
    let identity_changed = stored.iter().any(|old| {
        kept(old)
            .is_some_and(|p| !same_issuer(&old.issuer, &p.issuer) || old.client_id != p.client_id)
    });
    let private_network_on = stored
        .iter()
        .any(|old| kept(old).is_some_and(|p| p.private_network && !old.private_network));
    let provider_removed = stored.iter().any(|old| kept(old).is_none());
    let provider_added = cfg.providers.iter().any(|p| p.existing_id.is_none());
    let server = store::mail_server(conn)?;
    let mailbox_verifier_changed = mailbox_verifier_changed(
        server.as_ref(),
        &before.mailbox_login,
        server.as_ref(),
        &cfg.mailbox,
    );
    Ok(SaveChecks {
        policy_changed: before.local_accounts.two_step_policy != cfg.local.two_step_policy,
        policy_loosened: cfg
            .local
            .two_step_policy
            .looser_than(before.local_accounts.two_step_policy),
        admins_allowed_now: cfg.sso_allow_administrators
            && !before.single_sign_on.allow_administrators,
        rules_changed: provider_rules_changed(conn, cfg)?,
        identity_changed,
        private_network_on,
        provider_removed,
        provider_added,
        mailbox_verifier_changed,
        links_at_risk: identity_links_at_risk(conn, cfg)?,
    })
}

/// `409 conflict`: the save removes identity links and was not acknowledged.
/// `fields` names the acknowledgement field with the code `links_at_risk`, so a
/// client can tell this `409` from the others on the same route.
pub(super) fn links_conflict(at_risk: i64, field: &str) -> AppError {
    let mut error = AppError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        format!(
            "This change of a provider's issuer or client id, or removal of a \
             provider, removes {at_risk} single sign-on identity link{}. Those \
             people can then no longer sign in with single sign-on until an \
             administrator allows them to re-link on the Single Sign-On page \
             (not at all with a removed provider). To go ahead, send the change \
             again with {field} set to true.",
            if at_risk == 1 { "" } else { "s" }
        ),
    );
    if let AppError::Api { body, .. } = &mut error {
        body.fields = Some(vec![FieldError {
            field: field.to_owned(),
            code: "links_at_risk".to_owned(),
            message: format!(
                "{at_risk} identity link{} would be removed.",
                if at_risk == 1 { "" } else { "s" }
            ),
        }]);
    }
    error
}

/// Who saves, from where, recorded as what.
pub(super) struct SaveContext<'a> {
    pub current: &'a CurrentSession,
    pub ip: &'a str,
    pub action: &'a str,
    pub now: i64,
}

/// Saves checked sign-in settings inside the caller's transaction: applies
/// them, withdraws what servers that no longer vouch vouched for, ends the
/// sessions of methods and providers that are gone, and records it in the audit
/// log (never secrets). Returns the settings afterwards and what changed.
pub(super) fn save_sign_in(
    conn: &Connection,
    keys: &Keyring,
    ctx: &SaveContext<'_>,
    cfg: &SignInConfig,
    before: &SignInMethodsView,
    checks: &SaveChecks,
) -> anyhow::Result<(SignInMethodsView, ProviderChanges)> {
    let (current, ip, now) = (ctx.current, ctx.ip, ctx.now);
    let trust_before = mail_trust(conn)?;
    let changes = apply_sign_in(conn, keys, cfg, now)?;
    if checks.policy_changed {
        store::answer_made_optional(conn)?;
    }
    let after = sign_in_view(conn)?;
    let trust = withdraw_old_trust(conn, &trust_before, &mail_trust(conn)?, current, ip, now)?;
    let mut sections = Vec::new();
    if before.local_accounts != after.local_accounts {
        sections.push("localAccounts");
    }
    if before.mailbox_login != after.mailbox_login {
        sections.push("mailboxLogin");
    }
    if before.single_sign_on != after.single_sign_on || !changes.secrets_replaced.is_empty() {
        sections.push("singleSignOn");
    }
    let revoked = revoke_disabled_method_sessions(conn, before, &after, &changes, current)?;
    // Added people whose first sign-in ended with it, or whose invitation the
    // change withdrew, are not kept.
    store::delete_orphan_provisional_people(conn, now)?;
    audit_admin(
        conn,
        current,
        ip,
        ctx.action,
        serde_json::json!({
            "changed": sections,
            "localAccountsEnabled": after.local_accounts.enabled,
            "twoStepPolicy": after.local_accounts.two_step_policy,
            "twoStepPolicyChanged": checks.policy_changed,
            "providerRulesChanged": checks.rules_changed,
            "mailboxLoginEnabled": after.mailbox_login.enabled,
            "singleSignOnEnabled": after.single_sign_on.enabled,
            "singleSignOnAdministratorsAllowed": after.single_sign_on.allow_administrators,
            "providers": changes,
            "sessionsRevoked": revoked,
            "mailTrustWithdrawn": trust,
        }),
        now,
    )?;
    record_mail_access(conn, current, ip, before, &after, now)?;
    Ok((after, changes))
}

/// How people of a provider get their mailbox, for the Changes list of Mailcow:
/// one entry for each provider where it changed.
fn record_mail_access(
    conn: &Connection,
    current: &CurrentSession,
    ip: &str,
    before: &SignInMethodsView,
    after: &SignInMethodsView,
    now: i64,
) -> anyhow::Result<()> {
    for p in &after.single_sign_on.providers {
        let old = before
            .single_sign_on
            .providers
            .iter()
            .find(|o| o.id == p.id)
            .map_or(MailAccess::default(), |o| o.mail_access);
        if p.mail_access != old {
            let mut d = serde_json::json!({
                "target": p.button_name, "from": old, "to": p.mail_access,
            });
            if p.mail_access == MailAccess::Automatic {
                // Not saved without it (`validate_save`).
                d["addressesTrusted"] = true.into();
            }
            audit_admin(conn, current, ip, "mailcow.mailbox_access.set", d, now)?;
        }
    }
    Ok(())
}

/// Ends the sessions that were signed in with a method that is now off: Local
/// Accounts turned off ends password sessions, Mailbox Login turned off ends its
/// sessions, Single Sign-On turned off ends all SSO sessions and a removed provider
/// ends that provider's sessions. Recovery sessions are kept, and so is the
/// session making the change, except when it came from a removed provider or the
/// issuer or client id of a provider changed. Returns how many sessions were
/// ended.
fn revoke_disabled_method_sessions(
    conn: &Connection,
    before: &SignInMethodsView,
    after: &SignInMethodsView,
    changes: &ProviderChanges,
    current: &CurrentSession,
) -> anyhow::Result<usize> {
    let keep = &current.token_hash;
    let mut n = 0;
    if before.local_accounts.enabled && !after.local_accounts.enabled {
        n += store::delete_method_sessions(conn, store::SESSION_METHOD_LOCAL, false, keep)?;
    }
    if before.mailbox_login.enabled && !after.mailbox_login.enabled {
        n += store::delete_method_sessions(conn, store::SESSION_METHOD_MAILBOX, false, keep)?;
    }
    let identity_changed =
        !changes.issuer_changed.is_empty() || !changes.client_id_changed.is_empty();
    // A removed provider's sessions and pending sign-ins end, including the
    // caller's if it came from that provider: as with an issuer change, the
    // provider that vouched for the session is gone.
    for id in &changes.removed {
        n += store::delete_method_sessions(conn, &store::session_method_sso(id), false, &[])?;
    }
    if identity_changed {
        // An issuer or client id changed: every single sign-on session and pending
        // sign-in ends (including the caller's, if it is one).
        n += store::delete_method_sessions(conn, &store::session_method_sso(""), true, &[])?;
    } else if before.single_sign_on.enabled && !after.single_sign_on.enabled {
        n += store::delete_method_sessions(conn, &store::session_method_sso(""), true, keep)?;
    }
    if before.single_sign_on.allow_administrators && !after.single_sign_on.allow_administrators {
        n += store::delete_administrator_sso_sessions(conn)?;
    }
    Ok(n)
}

// ---------------------------------------------------------------------------
// Mail server
// ---------------------------------------------------------------------------

/// The mail server setting.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailServerResponse {
    /// The configured mail server, or `null` if none is set.
    pub mail_server: Option<MailServerView>,
}

/// The configured mail server. The Mailcow API key is reported only as `apiKeySet`.
#[utoipa::path(
    get,
    path = "/admin/settings/mail-server",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Mail server", body = MailServerResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_mail_server(State(state): State<AppState>) -> ApiResult<Json<MailServerResponse>> {
    let mail_server = state.db().call(|c| mail_server_view(c)).await?;
    Ok(Json(MailServerResponse { mail_server }))
}

/// Set the mail server. For Mailcow, `apiKey` omitted keeps the stored key, `null`
/// removes it, a string replaces it. Switching to `other` removes the key. Changing
/// the Mailcow host while a key is stored requires `apiKey` (a new key or `null`):
/// otherwise `422` with field `apiKey`, code `resend_required`.
///
/// While Mailbox Login is on and checks passwords against the mail server, a
/// change that gives it another IMAP server needs a fresh "Confirm It Is You"
/// (`POST /account/confirm`); otherwise `403 confirm_required` and nothing is
/// saved.
#[utoipa::path(
    put,
    path = "/admin/settings/mail-server",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = MailServerInput,
    responses(
        (status = 200, description = "Saved", body = MailServerResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected`, or `confirm_required` (Mailbox Login is on and checks passwords against this server, and the change gives it another IMAP server or another separate filter host)", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn put_mail_server(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<MailServerInput>,
) -> ApiResult<Json<MailServerResponse>> {
    refuse_from_recovery(&current, "the mail server")?;
    let private_network = body.private_network();
    let mut errors = Errors::default();
    let mail = validate_mail_server(&mut errors, "", &body);
    if !errors.is_empty() {
        let fields = errors
            .into_vec()
            .into_iter()
            .map(|mut f| {
                f.field = f.field.trim_start_matches('.').to_owned();
                f
            })
            .collect();
        return Err(AppError::validation(fields));
    }
    let now = state.clock().now();
    let st = state.clone();
    let ip = ip.to_string();
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let had_key = store::secret_exists(&tx, store::MAILCOW_API_KEY)?;
            let old_server = store::mail_server(&tx)?;
            // While Mailbox Login checks passwords against the mail server, a
            // change of that server decides whose mail a sign-in opens: a fresh
            // "Confirm It Is You", as on the sign-in settings.
            // The same for the Mail Server's separate filter host (Sieve
            // Host): the passwords Mailbox Login stores are sent there too.
            if let Some(mailbox) = store::sign_in(&tx)?.map(|s| s.mailbox) {
                let filters_of = |m: Option<&MailServer>| {
                    m.and_then(crate::mail::mail_filter_server)
                        .map(|f| filter_host_key(&f.host))
                };
                let filter_host_changed = mailbox.enabled
                    && mailbox.server == MailboxServerChoice::MailServer
                    && filters_of(old_server.as_ref()) != filters_of(Some(&mail.0));
                if (filter_host_changed
                    || mailbox_verifier_changed(
                        old_server.as_ref(),
                        &mailbox,
                        Some(&mail.0),
                        &mailbox,
                    ))
                    && current.session.confirmed_until <= now
                {
                    return Ok(Err(AppError::confirm_required()));
                }
            }
            let old_host = old_server.map(|m| mail_host(&m).to_owned());
            let host_changed = old_host.as_deref().is_some_and(|h| h != mail_host(&mail.0));
            // A stored API key is never sent to a new host unless it is entered again.
            if host_changed && had_key && matches!(mail.1, SecretChange::Keep) {
                let mut e = Errors::default();
                e.add(
                    "apiKey",
                    "resend_required",
                    "The host changed. Enter the API key again (or remove it); the stored key is not sent to a new host.",
                );
                return Ok(Err(AppError::validation(e.into_vec())));
            }
            let trust_before = mail_trust(&tx)?;
            let private_before = store::mail_server_private_network(&tx)?;
            apply_mail_server(&tx, st.keys(), Some(&mail), private_network, now)?;
            let trust = withdraw_old_trust(&tx, &trust_before, &mail_trust(&tx)?, &current, &ip, now)?;
            let api_key = match (&mail.1, had_key) {
                (SecretChange::Set(_), _) => "replaced",
                (SecretChange::Remove, true) => "removed",
                _ => "unchanged",
            };
            let kind = match mail.0 {
                MailServer::Mailcow { .. } => "mailcow",
                MailServer::Other { .. } => "other",
            };
            audit_admin(
                &tx,
                &current,
                &ip,
                "settings.mail_server.updated",
                serde_json::json!({
                    "kind": kind,
                    "apiKey": api_key,
                    "hostChanged": host_changed,
                    "privateNetwork": private_network,
                    "privateNetworkChanged": private_network != private_before,
                    "mailTrustWithdrawn": trust,
                }),
                now,
            )?;
            let view = mail_server_view(&tx)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await?;
    let mail_server = result?;
    state.refresh_mail_policy().await?;
    drop_orphaned_mailbox_passwords(&state).await;
    Ok(Json(MailServerResponse { mail_server }))
}

/// The host a mail server's credentials go to: the Mailcow host, or the IMAP host.
fn mail_host(m: &MailServer) -> &str {
    match m {
        MailServer::Mailcow { host } => host,
        MailServer::Other { imap, .. } => &imap.host,
    }
}

/// Remove the mail server (and its API key). Refused with `409 conflict` while
/// Mailbox Login is on and uses this server.
#[utoipa::path(
    delete,
    path = "/admin/settings/mail-server",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Removed", body = MailServerResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 409, description = "`conflict`: Mailbox Login uses this server", body = ApiError),
    )
)]
pub async fn delete_mail_server(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
) -> ApiResult<Json<MailServerResponse>> {
    refuse_from_recovery(&current, "the mail server")?;
    let now = state.clock().now();
    let st = state.clone();
    let ip = ip.to_string();
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let in_use = store::sign_in(&tx)?.is_some_and(|s| {
                s.mailbox.enabled && s.mailbox.server == MailboxServerChoice::MailServer
            });
            if in_use {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "Mailbox Login uses this mail server. Turn Mailbox Login off or give it a different server first.",
                )));
            }
            let trust_before = mail_trust(&tx)?;
            apply_mail_server(&tx, st.keys(), None, false, now)?;
            let trust = withdraw_old_trust(&tx, &trust_before, &mail_trust(&tx)?, &current, &ip, now)?;
            audit_admin(
                &tx,
                &current,
                &ip,
                "settings.mail_server.removed",
                serde_json::json!({ "mailTrustWithdrawn": trust }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await?;
    result?;
    state.refresh_mail_policy().await?;
    drop_orphaned_mailbox_passwords(&state).await;
    Ok(Json(MailServerResponse { mail_server: None }))
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

/// Paging for the audit log.
#[derive(Debug, Clone, Copy, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
    /// Entries to return, 1–200. Default 50.
    pub limit: Option<u32>,
    /// Only entries with an id below this (for the next page).
    pub before: Option<i64>,
}

/// A page of the audit log.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogResponse {
    /// Entries, newest first.
    pub entries: Vec<AuditEntry>,
}

fn parse_audit_query(raw: Option<&str>) -> Result<AuditQuery, AppError> {
    let mut q = AuditQuery {
        limit: None,
        before: None,
    };
    let mut errors = Errors::default();
    for pair in raw.unwrap_or("").split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "limit" => match v.parse::<u32>() {
                Ok(n) if (1..=200).contains(&n) => q.limit = Some(n),
                _ => errors.add("limit", "invalid", "Use a number from 1 to 200."),
            },
            "before" => match v.parse::<i64>() {
                Ok(n) => q.before = Some(n),
                Err(_) => errors.add("before", "invalid", "Use an entry id."),
            },
            _ => errors.add(
                k.chars().take(32).collect::<String>(),
                "unknown",
                "Unknown parameter.",
            ),
        }
    }
    errors.finish(q).map_err(AppError::validation)
}

/// Security-relevant events, newest first.
#[utoipa::path(
    get,
    path = "/admin/audit-log",
    tag = "admin",
    security(("session" = [])),
    params(AuditQuery),
    responses(
        (status = 200, description = "Audit log entries", body = AuditLogResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn audit_log(
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<AuditLogResponse>> {
    let q = parse_audit_query(raw.as_deref())?;
    let entries = state
        .db()
        .call(move |c| store::audit_entries(c, q.limit.unwrap_or(50), q.before))
        .await?;
    Ok(Json(AuditLogResponse { entries }))
}

// ---------------------------------------------------------------------------
// Two-step verification
// ---------------------------------------------------------------------------

/// How a person normally signs in, on the administrator's two-step page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignsInWith {
    /// A WeMailIt password.
    LocalAccounts,
    /// A mailbox password.
    MailboxLogin,
    /// Single sign-on.
    SingleSignOn,
}

/// One person's two-step verification.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TwoStepPerson {
    /// Person id (for the reset route).
    pub id: String,
    /// Full name.
    pub name: String,
    /// Email address.
    pub email: String,
    /// Role.
    pub role: store::Role,
    /// How they normally sign in.
    pub signs_in_with: SignsInWith,
    /// Two-step verification is on.
    pub enabled: bool,
    /// When it was turned on.
    pub enabled_at: Option<i64>,
    /// The policy requires it for them.
    pub required: bool,
    /// When it was last reset by an administrator or the server command.
    pub reset_at: Option<i64>,
    /// Who reset it (email address of the administrator, or "server command").
    pub reset_by: Option<String>,
    /// This is the signed-in administrator (who cannot reset themselves).
    pub you: bool,
    /// Passkeys and security keys (not removed); a reset removes them all
    /// (passkeys.html, D20).
    pub passkeys: i64,
}

/// The two-step settings and everyone's state.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TwoStepAdminResponse {
    /// Who must use two-step verification.
    pub policy: crate::settings::TwoStepPolicy,
    /// Ask for the second step after Mailbox Login. Default on.
    pub ask_after_mailbox_login: bool,
    /// Offer "Trust This Browser For 30 Days". Default on.
    pub allow_trusted_browsers: bool,
    /// The update to fewer confirmations changed the policy from Administrators
    /// Only to Optional, and nobody has saved these settings since.
    pub made_optional_by_update: bool,
    /// Everyone not disabled, administrators first.
    pub people: Vec<TwoStepPerson>,
}

fn two_step_view(conn: &Connection, me: i64) -> anyhow::Result<TwoStepAdminResponse> {
    use crate::two_step::FirstStep;
    let policy = store::sign_in(conn)?.map_or_else(crate::settings::TwoStepPolicy::default, |s| {
        s.local.two_step_policy
    });
    let settings = store::two_step_settings(conn)?;
    let keys = store::passkeys::people_with_keys(conn)?;
    let people = store::two_step_people(conn)?
        .into_iter()
        .map(|p| {
            let first = crate::two_step::usual_first_step(p.has_password, p.origin.as_deref());
            TwoStepPerson {
                passkeys: keys.get(&p.user.id).map_or(0, |k| k.0),
                id: p.user.public_id.clone(),
                name: p.user.name.clone(),
                email: p.user.email.clone(),
                role: p.user.role,
                signs_in_with: match first {
                    FirstStep::Local | FirstStep::Recovery => SignsInWith::LocalAccounts,
                    FirstStep::Mailbox => SignsInWith::MailboxLogin,
                    FirstStep::SingleSignOn => SignsInWith::SingleSignOn,
                },
                enabled: p.user.two_step_enabled,
                enabled_at: p.enabled_at,
                required: crate::two_step::required_by_policy(
                    policy,
                    &settings,
                    p.user.role,
                    first,
                )
                .is_some(),
                reset_at: p.reset.as_ref().map(|r| r.0),
                reset_by: p.reset.map(|r| r.1),
                you: p.user.id == me,
            }
        })
        .collect();
    Ok(TwoStepAdminResponse {
        policy,
        ask_after_mailbox_login: settings.ask_after_mailbox_login,
        allow_trusted_browsers: settings.allow_trusted_browsers,
        made_optional_by_update: store::two_step_made_optional(conn)?,
        people,
    })
}

/// Two-step verification settings and everyone's state.
#[utoipa::path(
    get,
    path = "/admin/two-step",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Settings and people", body = TwoStepAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_two_step(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<TwoStepAdminResponse>> {
    let me = current.session.user.id;
    Ok(Json(state.db().call(move |c| two_step_view(c, me)).await?))
}

/// New two-step verification settings.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TwoStepSettingsInput {
    /// Who must use two-step verification.
    pub policy: crate::settings::TwoStepPolicy,
    /// Ask for the second step after Mailbox Login.
    pub ask_after_mailbox_login: bool,
    /// Offer "Trust This Browser For 30 Days".
    pub allow_trusted_browsers: bool,
}

/// Change the two-step verification settings.
///
/// Loosening them (fewer people who must use it, not asking after Mailbox
/// Login, trusted browsers on) needs "Confirm It Is You"; making them stricter
/// does not. A stricter policy applies from each
/// person's next sign-in. Turning trusted browsers off forgets every trusted
/// browser of everyone at once.
#[utoipa::path(
    put,
    path = "/admin/two-step",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = TwoStepSettingsInput,
    responses(
        (status = 200, description = "Saved", body = TwoStepAdminResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
    )
)]
pub async fn put_two_step(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<TwoStepSettingsInput>,
) -> ApiResult<Json<TwoStepAdminResponse>> {
    let now = state.clock().now();
    let ip = ip.to_string();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(mut stored) = store::sign_in(&tx)? else {
                return Ok(Err(AppError::setup_required()));
            };
            let before = store::two_step_settings(&tx)?;
            let policy_before = stored.local.two_step_policy;
            stored.local.two_step_policy = body.policy;
            store::put_sign_in(&tx, &stored, now)?;
            let after = store::TwoStepSettings {
                ask_after_mailbox_login: body.ask_after_mailbox_login,
                allow_trusted_browsers: body.allow_trusted_browsers,
            };
            let looser = body.policy.looser_than(policy_before)
                || (before.ask_after_mailbox_login && !after.ask_after_mailbox_login)
                || (after.allow_trusted_browsers && !before.allow_trusted_browsers);
            // From the recovery sign-in every change of these rules asks.
            if looser || current.session.kind == store::SessionKind::Recovery {
                if let Err(refused) = super::account::require_proof(&current, now) {
                    return Ok(Err(refused));
                }
            }
            store::put_two_step_settings(&tx, &after, now)?;
            let forgotten = if before.allow_trusted_browsers && !after.allow_trusted_browsers {
                store::delete_all_trusted_browsers(&tx)?
            } else {
                0
            };
            audit_admin(
                &tx,
                &current,
                &ip,
                "settings.two_step.updated",
                serde_json::json!({
                    "policyBefore": policy_before,
                    "policy": body.policy,
                    "askAfterMailboxLogin": after.ask_after_mailbox_login,
                    "allowTrustedBrowsers": after.allow_trusted_browsers,
                    "trustedBrowsersForgotten": forgotten,
                }),
                now,
            )?;
            let view = two_step_view(&tx, current.session.user.id)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

/// Why a person's two-step verification is reset.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetTwoStepRequest {
    /// Optional reason for the audit log, at most 200 characters.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Longest reset reason.
pub const RESET_REASON_MAX: usize = 200;

/// Reset another person's two-step verification (they lost their phone and
/// their recovery codes).
///
/// Turns it off, deletes the app's secret, recovery codes and trusted browsers,
/// and signs them out everywhere. If the policy requires it, they set it up again
/// at their next sign-in. Needs a fresh "Confirm It Is You". Administrators can
/// reset anyone else, including other administrators, but not themselves. Works
/// from the recovery sign-in too (an administrator can always recover another
/// person's account); the audit entry then has `fromRecoverySignIn: true`.
#[utoipa::path(
    post,
    path = "/admin/two-step/people/{userId}/reset",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/two-step`")),
    request_body = ResetTwoStepRequest,
    responses(
        (status = 204, description = "Reset; they are signed out"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: you cannot reset your own, or, as an administrator through a provider's group, that of an administrator who is not", body = ApiError),
        (status = 422, description = "`validation_failed`: `reason` too long", body = ApiError),
    )
)]
pub async fn reset_two_step(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    axum::extract::Path(user_id): axum::extract::Path<String>,
    ApiJson(body): ApiJson<ResetTwoStepRequest>,
) -> ApiResult<StatusCode> {
    // Allowed from the recovery sign-in too: an administrator can always
    // recover another person's account (owner's decision, 2026-12-05; this
    // reverses passkeysweb-sec-recheck C). Still an administrator (route
    // class), still a fresh proof, never yourself, and the audit entry says
    // the recovery sign-in was used.
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let reason = body
        .reason
        .map(|r| r.trim().to_owned())
        .filter(|r| !r.is_empty());
    if reason
        .as_ref()
        .is_some_and(|r| r.chars().count() > RESET_REASON_MAX || r.chars().any(char::is_control))
    {
        let mut e = Errors::default();
        e.add(
            "reason",
            "invalid",
            "Use at most 200 characters on one line.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    let ip = ip.to_string();
    let target = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Security review L3: the actor is still an administrator who can
            // sign in, checked inside the change.
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(AppError::new(
                    StatusCode::NOT_FOUND,
                    ErrorCode::NotFound,
                    "No such person.",
                )));
            };
            if target.id == current.session.user.id {
                return Ok(Err(AppError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Conflict,
                    "You cannot reset your own two-step verification. Ask another administrator.",
                )));
            }
            if store::out_of_group_reach(&tx, current.session.user.id, &target)? {
                return Ok(Err(group_administrator_refused()));
            }
            let was_enabled = store::delete_two_step(&tx, target.id)?;
            // passkeys.html D20: the reset also removes every passkey and
            // security key (marked and kept) and clears the stored "on" fact.
            let keys_removed = store::passkeys::mark_all_removed(
                &tx,
                target.id,
                false,
                &current.session.user.email,
                "two_step_reset",
                now,
            )?
            .len();
            store::delete_user_sessions(&tx, target.id)?;
            store::set_two_step_reset(&tx, target.id, &current.session.user.email, now)?;
            audit_admin(
                &tx,
                &current,
                &ip,
                "two_step.reset",
                serde_json::json!({
                    "target": target.email,
                    "targetId": target.public_id,
                    "wasEnabled": was_enabled,
                    "reason": reason,
                    "sessionsEnded": true,
                    "passkeysRemoved": keys_removed,
                    "fromRecoverySignIn": from_recovery,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(target.id))
        })
        .await??;
    // Their pending sign-ins ended: so do the mailboxes waiting for them.
    state.deferred_mailboxes().forget_user(target, None);
    // The reset holds their scheduled messages for a check (Send Later M5).
    crate::later::hold_for_check(&state, target).await;
    Ok(StatusCode::NO_CONTENT)
}
