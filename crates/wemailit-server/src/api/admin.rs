//! Administration: general settings, sign-in methods, mail server, audit log.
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
use rusqlite::Connection;
use serde::Serialize;
use utoipa::{IntoParams, ToSchema};

use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use crate::crypto::{b64url, random_bytes, Keyring};
use crate::settings::{
    slugify, validate_mail_server, validate_sign_in, Errors, GeneralSettings,
    LocalAccountsSettings, MailServer, MailServerInput, MailServerView, MailboxLoginSettings,
    MailboxServerChoice, SecretChange, SignInConfig, SignInMethodsInput, SignInMethodsView,
    SingleSignOnView, SsoProviderView,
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
}

/// Saves validated sign-in settings and providers (inside the caller's transaction).
/// Providers not listed are deleted with their secrets. New client secrets are
/// encrypted under the current key.
///
/// # Errors
///
/// Database or crypto failures.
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
        },
        now,
    )?;
    let existing = store::providers(conn)?;
    let keep: BTreeSet<&str> = cfg
        .providers
        .iter()
        .filter_map(|p| p.existing_id.as_deref())
        .collect();
    let mut changes = ProviderChanges::default();
    let mut taken = BTreeSet::new();
    for p in &existing {
        if keep.contains(p.public_id.as_str()) {
            taken.insert(p.slug.clone());
        } else {
            store::delete_provider(conn, &p.public_id)?;
            changes.removed.push(p.public_id.clone());
        }
    }
    for (position, p) in cfg.providers.iter().enumerate() {
        let (public_id, slug) = if let Some(id) = &p.existing_id {
            let slug = existing
                .iter()
                .find(|e| &e.public_id == id)
                .map(|e| e.slug.clone())
                .ok_or_else(|| anyhow::anyhow!("provider {id} vanished"))?;
            (id.clone(), slug)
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
                new_people: p.new_people,
                require_verified_email: p.require_verified_email,
            },
            i64::try_from(position)?,
            now,
        )?;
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
    now: i64,
) -> anyhow::Result<()> {
    match mail {
        None => store::delete_mail_server(conn),
        Some((m, change)) => {
            store::put_mail_server(conn, m, now)?;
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

fn sign_in_view(conn: &Connection) -> anyhow::Result<SignInMethodsView> {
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
                new_people: p.new_people,
                require_verified_email: p.require_verified_email,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(SignInMethodsView {
        local_accounts: stored.local,
        mailbox_login: stored.mailbox,
        single_sign_on: SingleSignOnView {
            enabled: stored.sso_enabled,
            providers,
        },
    })
}

fn mail_server_view(conn: &Connection) -> anyhow::Result<Option<MailServerView>> {
    Ok(match store::mail_server(conn)? {
        None => None,
        Some(MailServer::Mailcow { host }) => Some(MailServerView::Mailcow {
            host,
            api_key_set: store::secret_exists(conn, store::MAILCOW_API_KEY)?,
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
        }),
    })
}

fn audit_admin(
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
    request_body = GeneralSettings,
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
    ApiJson(body): ApiJson<GeneralSettings>,
) -> ApiResult<Json<GeneralSettings>> {
    let now = state.clock().now();
    let ip = ip.to_string();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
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
            Ok(())
        })
        .await?;
    Ok(Json(body))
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
/// keep the stored one), entries without `id` are added (secret required), and
/// stored providers not listed are deleted. A provider's slug, and so its redirect
/// URL, never changes after it is created.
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
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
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
            let mail_configured = store::mail_server(&tx)?.is_some();
            let existing: Vec<String> = store::providers(&tx)?
                .into_iter()
                .map(|p| p.public_id)
                .collect();
            let mut errors = Errors::default();
            let cfg = validate_sign_in(&mut errors, "", &body, mail_configured, &existing);
            if !errors.is_empty() {
                // Field paths were built with an empty prefix; drop the leading dot.
                let fields = errors
                    .into_vec()
                    .into_iter()
                    .map(|mut f| {
                        f.field = f.field.trim_start_matches('.').to_owned();
                        if f.field.is_empty() {
                            "signInMethods".clone_into(&mut f.field);
                        }
                        f
                    })
                    .collect();
                return Ok(Err(AppError::validation(fields)));
            }
            let before = sign_in_view(&tx)?;
            let changes = apply_sign_in(&tx, st.keys(), &cfg, now)?;
            let after = sign_in_view(&tx)?;
            let mut sections = Vec::new();
            if before.local_accounts != after.local_accounts {
                sections.push("localAccounts");
            }
            if before.mailbox_login != after.mailbox_login {
                sections.push("mailboxLogin");
            }
            if before.single_sign_on != after.single_sign_on || !changes.secrets_replaced.is_empty()
            {
                sections.push("singleSignOn");
            }
            audit_admin(
                &tx,
                &current,
                &ip,
                "settings.sign_in.updated",
                serde_json::json!({
                    "changed": sections,
                    "localAccountsEnabled": after.local_accounts.enabled,
                    "mailboxLoginEnabled": after.mailbox_login.enabled,
                    "singleSignOnEnabled": after.single_sign_on.enabled,
                    "providers": changes,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(after))
        })
        .await?;
    Ok(Json(result?))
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
/// removes it, a string replaces it. Switching to `other` removes the key.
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
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn put_mail_server(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<MailServerInput>,
) -> ApiResult<Json<MailServerResponse>> {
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
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let had_key = store::secret_exists(&tx, store::MAILCOW_API_KEY)?;
            apply_mail_server(&tx, st.keys(), Some(&mail), now)?;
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
                serde_json::json!({ "kind": kind, "apiKey": api_key }),
                now,
            )?;
            let view = mail_server_view(&tx)?;
            tx.commit()?;
            Ok(view)
        })
        .await?;
    Ok(Json(MailServerResponse { mail_server: view }))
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
            apply_mail_server(&tx, st.keys(), None, now)?;
            audit_admin(&tx, &current, &ip, "settings.mail_server.removed", serde_json::json!({}), now)?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await?;
    result?;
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
