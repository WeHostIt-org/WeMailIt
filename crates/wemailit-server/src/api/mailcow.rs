//! Administration · Mail Server · Mailcow: Mailcow control through Mailcow's
//! API (see [`crate::mailcow`]).
//!
//! # Who may do what
//!
//! Every route here is [`super::Access::Administrator`], checked on the server
//! by the route table. On top of that:
//!
//! - **Reads** (`GET`) contact Mailcow only with `get` routes and never change
//!   anything there. They run on page open and Refresh only.
//! - **Test** sends three requests (version, domains, the key check) and saves
//!   nothing. Not from the recovery sign-in.
//! - **Save** (`PUT /admin/mailcow/connection`) tests again, then saves. A new
//!   key (or turning changes on) needs a fresh Confirm It Is You
//!   (`POST /account/confirm`, 5 minutes). Not from the recovery sign-in.
//! - **Changes** (everything else that is not a read) need, in this order: not
//!   the recovery sign-in; a saved connection; a read-write key; Allow Changes
//!   From WeMailIt on; and Confirm It Is You for Mailcow in this session ([`require_change`]):
//!   the first change of a session needs a fresh proof, which is then remembered
//!   for the session (`mailcow_confirmed_sessions`, cleared when the key is
//!   replaced or removed or changes are turned off). The one exception to "not
//!   the recovery sign-in" is Reset Password for another person's mailbox
//!   ([`password_link`], and [`withdraw_password_link`]): an administrator can
//!   always recover another person's account (owner's decision, 2026-12-05).
//!   From the recovery sign-in they need a fresh proof every time and work only
//!   for the mailbox of a WeMailIt person who is not an administrator (never
//!   the administrator's own, another administrator's, a shared one or one
//!   without a person). Every other change stays refused there.
//! - Turning changes off and removing the key need no proof (they only take
//!   power away).
//!
//! Every change and every refused or unknown attempt is recorded in the audit
//! log as `mailcow.*` with `{target, result, reason}`; never a key, password or
//! link. **Nothing here deletes anything in Mailcow**: the client has no delete
//! route.
//!
//! # The one secret shown
//!
//! A new app password is made by WeMailIt (Mailcow needs the value) and returned
//! once, in the answer of `POST .../app-passwords`. It is not stored, logged or
//! audited, and cannot be read again. API keys are never returned by any route.
//!
//! # Reset Password
//!
//! `POST .../password-link` makes a one-time link (24 hours) and returns its
//! token once; only its SHA-256 is stored. By default it blocks the mailbox's
//! sign-in (`active: 2`) until the new password is set. The person opens
//! `/mailbox-password#<token>` and sets the password through the public
//! `POST /mailbox-password/check` and `POST /mailbox-password/set` (throttled per
//! client address). Setting it sends the password to Mailcow and allows sign-in
//! again if the link blocked it. WeMailIt never keeps the password.
//!
//! An open link stops working (it is withdrawn; the row is kept) when an
//! administrator presses Withdraw Link, Block Sign-In or Turn Off (here or from
//! People, also when the mailbox already was so), makes a newer link, removes
//! the connection or saves it with another address. These and setting a
//! password through a link take a per-mailbox lock, so they never overlap on
//! one server.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::admin::{new_public_id, refuse_from_recovery};
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use crate::crypto::{b64url, hash_token, random_bytes, Token};
use crate::mailcow::client::{
    self, Alias, AliasDomain, AppPassword, Domain, KeyRefusal, LogKind, LogLevel, Mailbox,
    MailboxState, Protocols, QuarantineItem, QueueItem, Read, Reason, SpecialTarget, Write,
};
use crate::mailcow::http::{Address, AddressProblem};
use crate::mailcow::store::{self as mstore, KeyAccess, API_KEY_SLOT};
use crate::mailcow::{self, Actor, Loaded, MailcowError, Target, Unreachable};
use crate::settings::{FieldError, SecretString};
use crate::store::{self, AuditEntry, NewUser, Role};
use crate::AppState;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn api_error(e: MailcowError) -> AppError {
    match e {
        MailcowError::NotSetUp => AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::MailcowNotSetUp,
            "Mailcow control is not set up. Set it up under Connection.",
        ),
        MailcowError::ChangesOff => AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::MailcowChangesOff,
            "Changes are switched off. Turn on Let WeMailIt Change Things In Mailcow under Connection.",
        ),
        MailcowError::ReadOnlyKey => AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::MailcowReadOnlyKey,
            "The saved API key is read-only. Replace it with a read-write key under Connection.",
        ),
        MailcowError::KeyRefused(KeyRefusal::WrongKey) => AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::MailcowKeyRefused,
            "Mailcow refused the API key. Check that it was copied whole and still exists in \
             Mailcow, then test it or save another key under Connection.",
        ),
        MailcowError::KeyRefused(KeyRefusal::AddressNotAllowed) => AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::MailcowKeyRefused,
            "Mailcow does not allow API access from this WeMailIt server's address. Add it in \
             Mailcow (System → Configuration → Access → API, \"Allow API access from these IP \
             addresses\"), then test the key under Connection.",
        ),
        MailcowError::Paused { retry_after } => AppError::Api {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: ApiError {
                code: ErrorCode::MailcowPaused,
                message: "Mailcow refused the API key several times, so WeMailIt waits before \
                          asking again. This keeps Mailcow from blocking this server."
                    .to_owned(),
                fields: None,
                retry_after_seconds: Some(retry_after.max(1)),
            },
        },
        MailcowError::Unreachable(Unreachable::Timeout) => AppError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::MailcowUnreachable,
            Unreachable::Timeout.message(),
        ),
        MailcowError::Unreachable(u) => {
            AppError::new(StatusCode::BAD_GATEWAY, ErrorCode::MailcowUnreachable, u.message())
        }
        MailcowError::OutcomeUnknown => AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::MailcowOutcomeUnknown,
            "Mailcow did not answer, so WeMailIt cannot tell yet whether the change was made. \
             Check what Mailcow has now before trying again.",
        ),
        MailcowError::Refused(r) => AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::MailcowRefused,
            r.text,
        ),
        MailcowError::NotFound => AppError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "Mailcow does not have that.",
        ),
        MailcowError::Database(e) => AppError::Internal(e),
    }
}

fn not_found(what: &str) -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        format!("Mailcow does not have that {what}."),
    )
}

pub(super) fn field(name: &str, code: &str, message: &str) -> AppError {
    AppError::validation(vec![FieldError {
        field: name.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }])
}

pub(super) fn mailbox_param(address: &str) -> ApiResult<String> {
    let a = client::normalise_address(address);
    if client::valid_mailbox(&a) {
        Ok(a)
    } else {
        Err(not_found("mailbox"))
    }
}

pub(super) fn actor(current: &CurrentSession, ip: std::net::IpAddr) -> Actor {
    Actor {
        user_id: current.session.user.id,
        email: current.session.user.email.clone(),
        client_ip: ip.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The saved connection. Never the key: only that one is saved and when.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    /// `https://host[:port]`.
    pub address: String,
    /// When the key was saved.
    pub key_saved_at: i64,
    /// When the key was last tested and accepted.
    pub key_tested_at: i64,
    /// What the key may do.
    pub key_access: KeyAccess,
    /// Allow Changes From WeMailIt (off by default).
    pub changes_allowed: bool,
    /// Mailcow refused the saved key: nothing is sent with it until it is
    /// tested again or replaced.
    pub key_refused: Option<KeyRefusedView>,
    /// Last answer from Mailcow.
    pub last_contact_at: Option<i64>,
    /// Mailcow's version, as it reported it.
    pub mailcow_version: Option<String>,
    /// A private address may be contacted (the Mail Server with the same host is
    /// marked as on a private network).
    pub private_network: bool,
    /// Mailcow's own admin page (`<address>/admin`), for what WeMailIt does not do.
    pub admin_page: String,
}

/// When and why Mailcow refused the saved key.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyRefusedView {
    /// When.
    pub at: i64,
    /// Why: a wrong key, or the key does not allow WeMailIt's address.
    pub reason: KeyRefusal,
}

/// Mailcow control's state, read without contacting Mailcow.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailcowStatus {
    /// The saved connection, if any.
    pub connection: Option<ConnectionView>,
    /// The Mail Server's Mailcow address, offered for setup.
    pub suggested_address: Option<String>,
    /// First Time Setup saved an API key for the Mail Server's Mailcow.
    pub setup_key_available: bool,
    /// This session already confirmed it is the administrator for Mailcow
    /// changes.
    pub session_confirmed: bool,
    /// This is the recovery sign-in: Mailcow control is read-only.
    pub recovery_session: bool,
    /// Requests to Mailcow are held back for this many seconds after refused keys.
    pub paused_for_seconds: Option<i64>,
}

async fn status_view(state: &AppState, current: &CurrentSession) -> ApiResult<MailcowStatus> {
    let token = current.token_hash;
    let recovery = current.session.kind == store::SessionKind::Recovery;
    let now = state.clock().now();
    let paused = state.mailcow().paused(now);
    Ok(state
        .db()
        .call(move |c| {
            let control = mstore::control(c)?;
            let mail_server = store::mail_server(c)?;
            let suggested = match &mail_server {
                Some(crate::settings::MailServer::Mailcow { host }) => {
                    Address::parse(host).ok().map(|a| a.origin())
                }
                _ => None,
            };
            let setup_key_available = matches!(
                mail_server,
                Some(crate::settings::MailServer::Mailcow { .. })
            ) && store::secret_exists(c, store::MAILCOW_API_KEY)?;
            let connection = match control {
                Some(ctl) => {
                    let private_network = Address::parse(&ctl.address)
                        .ok()
                        .map(|a| mailcow::reach_for(c, &a))
                        .transpose()?
                        .is_some_and(|r| r.private_network);
                    Some(ConnectionView {
                        admin_page: format!("{}/admin", ctl.address),
                        address: ctl.address,
                        key_saved_at: ctl.key_saved_at,
                        key_tested_at: ctl.key_tested_at,
                        key_access: ctl.key_access,
                        changes_allowed: ctl.changes_allowed,
                        key_refused: ctl
                            .key_refused
                            .map(|(at, reason)| KeyRefusedView { at, reason }),
                        last_contact_at: ctl.last_contact_at,
                        mailcow_version: ctl.mailcow_version,
                        private_network,
                    })
                }
                None => None,
            };
            Ok(MailcowStatus {
                connection,
                suggested_address: suggested,
                setup_key_available,
                session_confirmed: mstore::session_confirmed(c, &token)?,
                recovery_session: recovery,
                paused_for_seconds: paused,
            })
        })
        .await?)
}

/// Mailcow control's state, without contacting Mailcow.
#[utoipa::path(
    get,
    path = "/admin/mailcow",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "The state", body = MailcowStatus),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: not an administrator", body = ApiError),
    )
)]
pub async fn get_status(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<MailcowStatus>> {
    Ok(Json(status_view(&state, &current).await?))
}

// ---------------------------------------------------------------------------
// Connection: Test, Save, Allow Changes, Remove Key
// ---------------------------------------------------------------------------

/// Which key a Test or Save uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// The key in `apiKey`.
    New,
    /// The saved key.
    Saved,
    /// The key saved during First Time Setup (only for the Mail Server's
    /// Mailcow host).
    Setup,
}

/// A connection to test or save.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionInput {
    /// Mailcow's address: `mail.example.com`, `mail.example.com:8443` or
    /// `https://mail.example.com`. HTTPS only; no user name, password, path or
    /// query.
    pub address: String,
    /// Which key.
    pub key_source: KeySource,
    /// The key, with `keySource: "new"`. Write-only: never returned.
    #[schema(value_type = Option<String>, format = Password, write_only)]
    #[serde(default)]
    pub api_key: Option<SecretString>,
    /// Save only: Allow Changes From WeMailIt (needs a read-write key and a
    /// fresh Confirm It Is You). Ignored by Test.
    #[serde(default)]
    pub changes_allowed: bool,
}

/// What a Test found.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    /// The address as WeMailIt will use it.
    pub address: String,
    /// What the key may do.
    pub key_access: KeyAccess,
    /// Mailcow's version.
    pub mailcow_version: Option<String>,
    /// Domains Mailcow reported.
    pub domains: usize,
}

/// Save Connection's test result: a failed test, or a read-only key with
/// changes asked, is recorded (a Save that did not save) and refused.
async fn refuse_unsaved(
    state: &AppState,
    who: &Actor,
    address: &str,
    changes_asked: bool,
    tested: Result<mailcow::Tested, MailcowError>,
    now: i64,
) -> ApiResult<mailcow::Tested> {
    let error = match tested {
        Ok(t) if changes_asked && t.access != KeyAccess::ReadWrite => MailcowError::ReadOnlyKey,
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    let outcome = error.audit();
    let (w, a) = (who.clone(), address.to_owned());
    state
        .db()
        .call(move |c| audit_plain(c, &w, "mailcow.connection.saved", &a, Err(outcome), now))
        .await?;
    Err(api_error(error))
}

/// Resolves the address and key of a Test or Save, in the database only.
async fn candidate(
    state: &AppState,
    input: &ConnectionInput,
) -> ApiResult<(Target, bool /* the saved key */)> {
    let address = Address::parse(&input.address).map_err(address_error)?;
    let st = state.clone();
    let source = input.key_source;
    let typed = input.api_key.as_ref().map(SecretString::to_zeroizing);
    if source == KeySource::New {
        let ok = typed.as_ref().is_some_and(|k| {
            let k = k.trim();
            !k.is_empty() && k.len() <= 256 && k.bytes().all(|b| b.is_ascii_graphic())
        });
        if !ok {
            return Err(field(
                "apiKey",
                "invalid",
                "Paste the API key from Mailcow (letters, digits and dashes).",
            ));
        }
    }
    let address2 = address.clone();
    let found = state
        .db()
        .call(move |c| {
            let reach = mailcow::reach_for(c, &address2)?;
            let key = match source {
                KeySource::New => typed.map(|k| Zeroizing::new(k.trim().to_owned())),
                KeySource::Setup => mailcow::setup_key_for(&st, c, &address2)?,
                KeySource::Saved => {
                    // The saved key only for the saved address: a key is never
                    // sent to another host than the one it was saved for.
                    match mstore::control(c)? {
                        Some(ctl)
                            if Address::parse(&ctl.address).ok().as_ref() == Some(&address2) =>
                        {
                            match crate::store::get_secret(c, API_KEY_SLOT)? {
                                Some(sealed) => {
                                    let bytes = st.keys().open(API_KEY_SLOT, &sealed)?;
                                    Some(Zeroizing::new(
                                        String::from_utf8_lossy(&bytes).into_owned(),
                                    ))
                                }
                                None => None,
                            }
                        }
                        _ => None,
                    }
                }
            };
            Ok((reach, key))
        })
        .await?;
    let (reach, key) = found;
    let Some(key) = key else {
        return Err(match source {
            KeySource::Setup => field(
                "keySource",
                "setup_key_unavailable",
                "No key from First Time Setup is saved for this address. Paste a key.",
            ),
            KeySource::Saved => field(
                "keySource",
                "saved_key_unavailable",
                "No key is saved for this address. Paste a key.",
            ),
            KeySource::New => field("apiKey", "required", "Paste the API key from Mailcow."),
        });
    };
    let saved = source == KeySource::Saved;
    let mut target = Target::unsaved(address, reach, key);
    if saved {
        target = target.as_saved();
    }
    Ok((target, saved))
}

fn address_error(p: AddressProblem) -> AppError {
    field("address", p.code(), p.message())
}

/// Tests a connection without saving anything: reads Mailcow's version and
/// domains and finds out what the key may do (an `edit` of a category Mailcow
/// does not have, with no items: read-only keys are refused with 403,
/// read-write keys get 404; nothing is changed). Three requests to Mailcow at
/// most; a refused key is counted towards the pause and never retried. Testing
/// the saved key clears its refused mark when it is accepted.
#[utoipa::path(
    post,
    path = "/admin/mailcow/test",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = ConnectionInput,
    responses(
        (status = 200, description = "Mailcow answered and accepted the key", body = TestResult),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 409, description = "`mailcow_key_refused`: nothing was saved", body = ApiError),
        (status = 422, description = "`validation_failed`: the address or key", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`: no answer in time", body = ApiError),
    )
)]
pub async fn test_connection(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<Json<TestResult>> {
    refuse_from_recovery(&current, "Mailcow control")?;
    let (target, saved) = candidate(&state, &input).await?;
    let result = mailcow::test(&state, &target).await;
    let now = state.clock().now();
    let who = actor(&current, ip);
    let address = target.address().origin();
    let audit_outcome = result.as_ref().map(|_| ()).map_err(MailcowError::audit);
    let saved_ok = match &result {
        Ok(t) if saved => Some((t.access, t.version.clone())),
        _ => None,
    };
    let addr = address.clone();
    state
        .db()
        .call(move |c| {
            if let Some((access, version)) = saved_ok {
                mstore::key_tested(c, access, version.as_deref(), now)?;
            }
            audit_plain(
                c,
                &who,
                "mailcow.connection.tested",
                &addr,
                audit_outcome,
                now,
            )
        })
        .await?;
    let t = result.map_err(api_error)?;
    Ok(Json(TestResult {
        address,
        key_access: t.access,
        mailcow_version: t.version,
        domains: t.domains,
    }))
}

fn audit_plain(
    c: &wemailit_sql::Conn,
    who: &Actor,
    action: &str,
    target: &str,
    outcome: Result<(), (&'static str, String)>,
    now: i64,
) -> anyhow::Result<()> {
    let mut details = json!({ "target": target });
    match outcome {
        Ok(()) => details["result"] = "done".into(),
        Err((result, reason)) => {
            details["result"] = result.into();
            details["reason"] = reason.into();
        }
    }
    store::audit(
        c,
        &store::NewAudit {
            actor_user_id: Some(who.user_id),
            actor: &who.email,
            action,
            client_ip: Some(&who.client_ip),
            details,
        },
        now,
    )
}

/// Saves the connection after testing it again (three requests). A new key
/// (from `apiKey` or First Time Setup) and turning changes on need a fresh
/// Confirm It Is You (`403 confirm_required`); that proof also counts as this
/// session's confirmation for Mailcow changes. A read-only key cannot have
/// changes on. Replacing the key makes every session confirm again.
#[utoipa::path(
    put,
    path = "/admin/mailcow/connection",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = ConnectionInput,
    responses(
        (status = 200, description = "Saved", body = MailcowStatus),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_key_refused` or `mailcow_read_only_key` (changes asked with a read-only key); nothing was saved", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn put_connection(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<ConnectionInput>,
) -> ApiResult<Json<MailcowStatus>> {
    refuse_from_recovery(&current, "Mailcow control")?;
    let now = state.clock().now();
    let new_key = input.key_source != KeySource::Saved;
    if new_key || input.changes_allowed {
        // Asked before anything is sent to Mailcow; was the switch already on?
        let already_on = state
            .db()
            .call(|c| Ok(mstore::control(c)?.is_some_and(|c| c.changes_allowed)))
            .await?;
        if new_key || !already_on {
            super::account::require_proof(&current, now)?;
        }
    }
    let (target, _) = candidate(&state, &input).await?;
    let who = actor(&current, ip);
    let address = target.address().origin();
    let tested = refuse_unsaved(
        &state,
        &who,
        &address,
        input.changes_allowed,
        mailcow::test(&state, &target).await,
        now,
    )
    .await?;
    let key = if new_key {
        Some(state.keys().seal(API_KEY_SLOT, target.key_bytes())?)
    } else {
        None
    };
    let token = current.token_hash;
    let changes = input.changes_allowed;
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let before = mstore::control(&tx)?;
            if let Some(sealed) = &key {
                store::put_secret(&tx, API_KEY_SLOT, sealed, now)?;
                mstore::clear_confirmed(&tx)?;
            }
            mstore::save_control(&tx, &address, tested.access, tested.version.as_deref(), now)?;
            if before.as_ref().is_some_and(|b| b.address != address) {
                // Links were made through the old Mailcow: they stop working.
                mstore::withdraw_all_links(&tx, mstore::Withdrawal::AddressChanged, now)?;
            }
            let was_on = before
                .as_ref()
                .is_some_and(|b| b.changes_allowed && b.address == address);
            if changes != mstore::control(&tx)?.is_some_and(|c| c.changes_allowed) {
                mstore::set_changes_allowed(&tx, changes, now)?;
            }
            if !changes {
                mstore::clear_confirmed(&tx)?;
            }
            audit_detail(
                &tx,
                &who,
                "mailcow.connection.saved",
                json!({
                    "target": address,
                    "result": "done",
                    "keyAccess": tested.access,
                    "keyReplaced": key.is_some(),
                }),
                now,
            )?;
            if changes && !was_on {
                audit_detail(
                    &tx,
                    &who,
                    "mailcow.changes.allowed",
                    json!({ "target": address, "result": "done" }),
                    now,
                )?;
            }
            if !changes && before.as_ref().is_some_and(|b| b.changes_allowed) {
                audit_detail(
                    &tx,
                    &who,
                    "mailcow.changes.turned_off",
                    json!({ "target": address, "result": "done", "via": "save" }),
                    now,
                )?;
            }
            if changes {
                // The fresh proof was checked above.
                mstore::confirm_session(&tx, &token, now)?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    Ok(Json(status_view(&state, &current).await?))
}

pub(super) fn audit_detail(
    c: &wemailit_sql::Conn,
    who: &Actor,
    action: &str,
    details: Value,
    now: i64,
) -> anyhow::Result<()> {
    store::audit(
        c,
        &store::NewAudit {
            actor_user_id: Some(who.user_id),
            actor: &who.email,
            action,
            client_ip: Some(&who.client_ip),
            details,
        },
        now,
    )
}

/// Allow Changes From WeMailIt on or off.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangesInput {
    /// On or off.
    pub allowed: bool,
}

/// Turns Allow Changes From WeMailIt on (a read-write key and a fresh Confirm
/// It Is You, every time) or off (no proof; every session must confirm again
/// after it is turned on). Does not contact Mailcow.
#[utoipa::path(
    put,
    path = "/admin/mailcow/changes-allowed",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = ChangesInput,
    responses(
        (status = 200, description = "Done", body = MailcowStatus),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
    )
)]
pub async fn put_changes_allowed(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<ChangesInput>,
) -> ApiResult<Json<MailcowStatus>> {
    refuse_from_recovery(&current, "Mailcow control")?;
    let now = state.clock().now();
    let control = state
        .db()
        .call(|c| mstore::control(c))
        .await?
        .ok_or_else(|| api_error(MailcowError::NotSetUp))?;
    if input.allowed {
        if control.key_access != KeyAccess::ReadWrite {
            return Err(api_error(MailcowError::ReadOnlyKey));
        }
        if let Some((_, why)) = control.key_refused {
            return Err(api_error(MailcowError::KeyRefused(why)));
        }
        super::account::require_proof(&current, now)?;
    }
    let who = actor(&current, ip);
    let token = current.token_hash;
    let on = input.allowed;
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if mstore::set_changes_allowed(&tx, on, now)? {
                if on {
                    mstore::confirm_session(&tx, &token, now)?;
                } else {
                    mstore::clear_confirmed(&tx)?;
                }
                audit_detail(
                    &tx,
                    &who,
                    if on {
                        "mailcow.changes.allowed"
                    } else {
                        "mailcow.changes.turned_off"
                    },
                    json!({ "target": control.address, "result": "done" }),
                    now,
                )?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    Ok(Json(status_view(&state, &current).await?))
}

/// Removes the saved connection and key (changes go off; nothing in Mailcow is
/// touched; the key itself stays in Mailcow until removed there). No proof
/// needed: it only takes power away.
#[utoipa::path(
    post,
    path = "/admin/mailcow/connection/remove",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Removed", body = MailcowStatus),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in) or `csrf_rejected`", body = ApiError),
    )
)]
pub async fn remove_connection(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
) -> ApiResult<Json<MailcowStatus>> {
    refuse_from_recovery(&current, "Mailcow control")?;
    let now = state.clock().now();
    let who = actor(&current, ip);
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if let Some(ctl) = mstore::control(&tx)? {
                mstore::remove_control(&tx, now)?;
                audit_detail(
                    &tx,
                    &who,
                    "mailcow.connection.removed",
                    json!({ "target": ctl.address, "result": "done" }),
                    now,
                )?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    Ok(Json(status_view(&state, &current).await?))
}

// ---------------------------------------------------------------------------
// The change gate
// ---------------------------------------------------------------------------

/// The checks before any Mailcow change, in this order: not the recovery
/// sign-in; a saved connection whose key is not marked refused; a read-write
/// key; Allow Changes From WeMailIt on; and Confirm It Is You for Mailcow in
/// this session (a fresh proof is remembered for the session). People's Block
/// Sign-In route calls this too.
///
/// # Errors
///
/// `403 forbidden` (recovery), `409 mailcow_*`, `403 confirm_required`.
pub(crate) async fn require_change(
    state: &AppState,
    current: &CurrentSession,
    ip: std::net::IpAddr,
) -> ApiResult<Loaded> {
    refuse_from_recovery(current, "Mailcow")?;
    require_change_checks(state, current, ip).await
}

/// [`require_change`] without the recovery refusal: every other check, in the
/// same order. Only for Reset Password ([`password_link`]), which an
/// administrator may use from the recovery sign-in to recover another person
/// (owner's decision, 2026-12-05); that route checks the rest itself.
async fn require_change_checks(
    state: &AppState,
    current: &CurrentSession,
    ip: std::net::IpAddr,
) -> ApiResult<Loaded> {
    let loaded = mailcow::load(state, false).await.map_err(api_error)?;
    if loaded.control.key_access != KeyAccess::ReadWrite {
        return Err(api_error(MailcowError::ReadOnlyKey));
    }
    if !loaded.control.changes_allowed {
        return Err(api_error(MailcowError::ChangesOff));
    }
    let now = state.clock().now();
    let token = current.token_hash;
    let fresh = current.session.confirmed_until > now;
    let who = actor(current, ip);
    let address = loaded.control.address.clone();
    let confirmed = state
        .db()
        .call(move |c| {
            if mstore::session_confirmed(c, &token)? {
                return Ok(true);
            }
            if !fresh {
                return Ok(false);
            }
            let tx = store::write_tx(c)?;
            mstore::confirm_session(&tx, &token, now)?;
            audit_detail(
                &tx,
                &who,
                "mailcow.confirmed",
                json!({ "target": address, "result": "done" }),
                now,
            )?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if confirmed {
        Ok(loaded)
    } else {
        Err(AppError::confirm_required())
    }
}

/// Records a change's outcome and turns an error into the API error.
async fn finish<T: Send + 'static>(
    state: &AppState,
    who: Actor,
    action: &'static str,
    target: String,
    extra: Value,
    result: Result<T, MailcowError>,
) -> ApiResult<T> {
    let now = state.clock().now();
    let outcome: Result<(), (&'static str, String)> = match &result {
        Ok(_) => Ok(()),
        // `failed`: WeMailIt's own database failed around the change. Recorded
        // when the database lets it (best effort below).
        Err(e) => Err(e.audit()),
    };
    let db_failed = matches!(result, Err(MailcowError::Database(_)));
    {
        let recorded = state
            .db()
            .call(move |c| {
                let mut details = json!({ "target": target });
                match outcome {
                    Ok(()) => details["result"] = "done".into(),
                    Err((r, reason)) => {
                        details["result"] = r.into();
                        details["reason"] = reason.into();
                    }
                }
                if let Value::Object(extra) = extra {
                    for (k, v) in extra {
                        details[k] = v;
                    }
                }
                audit_detail(c, &who, action, details, now)
            })
            .await;
        if let Err(e) = recorded {
            if !db_failed {
                return Err(e.into());
            }
            // The database already failed: the original error is the answer.
            tracing::warn!("a failed Mailcow change could not be recorded");
        }
    }
    result.map_err(api_error)
}

/// What a change did.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeDone {
    /// `done`, or `already` when Mailcow already had it so (nothing was sent).
    pub result: ChangeResult,
    /// Open Reset Password links of the mailbox that stopped working with this
    /// change (Block Sign-In, Turn Off, Withdraw Link); 0 otherwise.
    pub links_withdrawn: u32,
}

/// `done` or `already`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeResult {
    /// Mailcow made the change.
    Done,
    /// Mailcow already had it so; nothing was sent.
    Already,
}

fn done() -> Json<ChangeDone> {
    Json(ChangeDone {
        result: ChangeResult::Done,
        links_withdrawn: 0,
    })
}

fn already() -> Json<ChangeDone> {
    Json(ChangeDone {
        result: ChangeResult::Already,
        links_withdrawn: 0,
    })
}

/// Withdraws a mailbox's open Reset Password links in one write transaction
/// with their audit entry (the rows are kept). Returns how many.
/// `from_recovery` is recorded as `fromRecoverySignIn` when given (Withdraw
/// Link, which a recovery sign-in may use).
async fn withdraw_mailbox_links(
    state: &AppState,
    who: Actor,
    mailbox: &str,
    why: mstore::Withdrawal,
    from_recovery: Option<bool>,
) -> ApiResult<u32> {
    let now = state.clock().now();
    let mailbox = mailbox.to_owned();
    let n = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let n = mstore::withdraw_links(&tx, &mailbox, why, now)?;
            if n > 0 {
                let mut details = json!({
                    "target": mailbox, "result": "done", "count": n, "why": why.as_str()
                });
                if let Some(r) = from_recovery {
                    details["fromRecoverySignIn"] = r.into();
                }
                audit_detail(
                    &tx,
                    &who,
                    "mailcow.mailbox.password_link_withdrawn",
                    details,
                    now,
                )?;
            }
            tx.commit()?;
            Ok(n)
        })
        .await?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Forgets that WeMailIt blocked this mailbox's sign-in for a link.
async fn forget_link_block(state: &AppState, mailbox: &str) -> ApiResult<()> {
    let mailbox = mailbox.to_owned();
    state
        .db()
        .call(move |c| mstore::clear_link_block(c, &mailbox))
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

async fn loaded_for_read(state: &AppState) -> ApiResult<Loaded> {
    mailcow::load(state, false).await.map_err(api_error)
}

async fn read(state: &AppState, loaded: &Loaded, route: Read) -> ApiResult<Value> {
    mailcow::read(state, &loaded.target, &route)
        .await
        .map_err(api_error)
}

async fn touch(state: &AppState, version: Option<String>) -> ApiResult<i64> {
    let now = state.clock().now();
    state
        .db()
        .call(move |c| mstore::touch_contact(c, version.as_deref(), now))
        .await?;
    Ok(now)
}

/// A count with a part.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxCounts {
    /// All mailboxes.
    pub total: usize,
    /// Sign-in blocked.
    pub sign_in_blocked: usize,
    /// Turned off.
    pub turned_off: usize,
}

/// Something the Overview points out.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Attention {
    /// A mailbox at 90% of its quota or more.
    #[serde(rename_all = "camelCase")]
    NearQuota {
        /// The mailbox.
        address: String,
        /// Percent used.
        percent: i64,
        /// Its quota, bytes.
        quota_bytes: i64,
    },
    /// Mail waiting in the queue.
    #[serde(rename_all = "camelCase")]
    Queue {
        /// Messages.
        count: usize,
        /// The oldest arrival, Unix seconds.
        oldest: i64,
    },
    /// Quarantined mail addressed to a mailbox no WeMailIt person has.
    #[serde(rename_all = "camelCase")]
    QuarantineUnread {
        /// Messages.
        count: usize,
        /// The address with the most.
        address: String,
    },
    /// WeMailIt people with an address in a Mailcow domain but no mailbox.
    #[serde(rename_all = "camelCase")]
    PeopleWithoutMailbox {
        /// Their names (at most 5).
        names: Vec<String>,
        /// How many.
        count: usize,
    },
}

/// Mailcow at a glance.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// Mailcow's version.
    pub mailcow_version: Option<String>,
    /// Domains.
    pub domains: usize,
    /// Domains turned on.
    pub domains_on: usize,
    /// Mailboxes.
    pub mailboxes: MailboxCounts,
    /// Bytes used by mailboxes.
    pub used_bytes: i64,
    /// Total quota of the domains, bytes.
    pub domain_quota_bytes: i64,
    /// Messages in the mail queue.
    pub queue: usize,
    /// Oldest message in the queue, Unix seconds.
    pub queue_oldest: Option<i64>,
    /// Quarantined messages.
    pub quarantine: usize,
    /// When this was read.
    pub read_at: i64,
    /// What needs attention.
    pub needs_attention: Vec<Attention>,
}

/// Mailcow at a glance: version, domains, mailboxes, quota used, mail queue,
/// quarantine, and what needs attention. Six reads.
#[utoipa::path(
    get,
    path = "/admin/mailcow/overview",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = Overview),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one read per tile, then the Needs Attention list
pub async fn get_overview(State(state): State<AppState>) -> ApiResult<Json<Overview>> {
    let loaded = loaded_for_read(&state).await?;
    let version = read(&state, &loaded, Read::Version).await?;
    let version = mailcow::version_of(&version);
    let domains: Vec<Domain> = client::elements(&read(&state, &loaded, Read::Domains).await?)
        .into_iter()
        .filter_map(Domain::of)
        .collect();
    let boxes: Vec<Mailbox> = client::elements(&read(&state, &loaded, Read::Mailboxes).await?)
        .into_iter()
        .filter_map(Mailbox::of)
        .collect();
    let queue: Vec<QueueItem> = client::elements(&read(&state, &loaded, Read::MailQueue).await?)
        .into_iter()
        .filter_map(QueueItem::of)
        .collect();
    let quarantine: Vec<QuarantineItem> =
        client::elements(&read(&state, &loaded, Read::Quarantine).await?)
            .into_iter()
            .filter_map(QuarantineItem::of)
            .collect();
    let read_at = touch(&state, version.clone()).await?;
    let people = state.db().call(|c| mstore::people_by_email(c)).await?;

    let mut attention = Vec::new();
    let mut near: Vec<&Mailbox> = boxes
        .iter()
        .filter(|m| m.quota_bytes > 0 && m.used_bytes * 100 >= m.quota_bytes * 90)
        .collect();
    near.sort_by_key(|m| std::cmp::Reverse(m.used_bytes * 100 / m.quota_bytes.max(1)));
    for m in near.into_iter().take(5) {
        attention.push(Attention::NearQuota {
            address: m.address.clone(),
            percent: m.used_bytes * 100 / m.quota_bytes.max(1),
            quota_bytes: m.quota_bytes,
        });
    }
    let queue_oldest = queue.iter().map(|q| q.arrival).filter(|a| *a > 0).min();
    if !queue.is_empty() {
        attention.push(Attention::Queue {
            count: queue.len(),
            oldest: queue_oldest.unwrap_or(0),
        });
    }
    let mut unread: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for q in &quarantine {
        let r = q.recipient.to_ascii_lowercase();
        if !people.contains_key(&r) {
            *unread.entry(r).or_default() += 1;
        }
    }
    if let Some((address, _)) = unread.iter().max_by_key(|(_, n)| **n) {
        attention.push(Attention::QuarantineUnread {
            count: unread.values().sum(),
            address: address.clone(),
        });
    }
    let domain_names: std::collections::BTreeSet<&str> =
        domains.iter().map(|d| d.name.as_str()).collect();
    let addresses: std::collections::BTreeSet<String> = boxes
        .iter()
        .map(|m| m.address.to_ascii_lowercase())
        .collect();
    let mut missing: Vec<String> = people
        .iter()
        .filter(|(email, _)| {
            email
                .rsplit_once('@')
                .is_some_and(|(_, d)| domain_names.contains(d))
                && !addresses.contains(*email)
        })
        .map(|(_, (_, name, _))| name.clone())
        .collect();
    missing.sort();
    if !missing.is_empty() {
        attention.push(Attention::PeopleWithoutMailbox {
            count: missing.len(),
            names: missing.into_iter().take(5).collect(),
        });
    }

    Ok(Json(Overview {
        mailcow_version: version,
        domains: domains.len(),
        domains_on: domains.iter().filter(|d| d.active).count(),
        mailboxes: MailboxCounts {
            total: boxes.len(),
            sign_in_blocked: boxes
                .iter()
                .filter(|m| m.state == MailboxState::SignInBlocked)
                .count(),
            turned_off: boxes
                .iter()
                .filter(|m| m.state == MailboxState::TurnedOff)
                .count(),
        },
        used_bytes: boxes.iter().map(|m| m.used_bytes).sum(),
        domain_quota_bytes: domains.iter().map(|d| d.max_bytes).sum(),
        queue: queue.len(),
        queue_oldest,
        quarantine: quarantine.len(),
        read_at,
        needs_attention: attention,
    }))
}

/// The WeMailIt person with a mailbox's address.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonRef {
    /// Person id.
    pub id: String,
    /// Name.
    pub name: String,
    /// The person is an administrator (from the recovery sign-in, Reset
    /// Password and Withdraw Link refuse their mailbox).
    pub administrator: bool,
}

/// A last sign-in.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInTime {
    /// `imap`, `smtp`, `pop3` or `sogo`.
    pub service: String,
    /// Unix seconds.
    pub at: i64,
}

/// One mailbox.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxView {
    /// The address.
    pub address: String,
    /// The name.
    pub name: String,
    /// The domain.
    pub domain: String,
    /// Sign-in state.
    pub state: MailboxState,
    /// Quota, bytes (0: none).
    pub quota_bytes: i64,
    /// Used, bytes.
    pub used_bytes: i64,
    /// Messages.
    pub messages: i64,
    /// Last sign-ins, newest first.
    pub last_sign_in: Vec<SignInTime>,
    /// Access by protocol (`null`: this Mailcow does not report it).
    pub protocols: Protocols,
    /// The WeMailIt person with this address.
    pub person: Option<PersonRef>,
    /// An unused Reset Password link ends then.
    pub reset_link_expires_at: Option<i64>,
    /// Sign-in is blocked by WeMailIt for a password link (Add Mailbox or
    /// Reset Password), not by an administrator: a new link keeps the block and
    /// allows sign-in when used.
    pub blocked_for_link: bool,
    /// "Your Access": whether you linked it with Link To Me.
    pub link_to_me: super::link_to_me::LinkToMeView,
}

/// A domain a mailbox can be added in.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainChoice {
    /// The domain.
    pub name: String,
    /// The default mailbox quota, bytes.
    pub default_mailbox_bytes: i64,
    /// Quota not yet given to mailboxes, bytes (`null`: no limit).
    pub free_bytes: Option<i64>,
}

/// The mailboxes.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxList {
    /// Every mailbox WeMailIt can show and change.
    pub mailboxes: Vec<MailboxView>,
    /// Mailboxes Mailcow listed that WeMailIt cannot show (an address it does
    /// not accept, or an unknown state); they are managed in Mailcow.
    pub skipped: usize,
    /// Domains turned on, for Add Mailbox.
    pub domains: Vec<DomainChoice>,
    /// Domains in all.
    pub domain_count: usize,
    /// When this was read.
    pub read_at: i64,
}

/// Every mailbox with its state, quota, last sign-in, access by protocol and
/// the WeMailIt person with its address. Two reads.
#[utoipa::path(
    get,
    path = "/admin/mailcow/mailboxes",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = MailboxList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_mailboxes(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<MailboxList>> {
    let loaded = loaded_for_read(&state).await?;
    let read_boxes = read(&state, &loaded, Read::Mailboxes).await?;
    let rows = client::elements(&read_boxes);
    let row_count = rows.len();
    let boxes: Vec<Mailbox> = rows.into_iter().filter_map(Mailbox::of).collect();
    let skipped = row_count - boxes.len();
    let domains: Vec<Domain> = client::elements(&read(&state, &loaded, Read::Domains).await?)
        .into_iter()
        .filter_map(Domain::of)
        .collect();
    let read_at = touch(&state, None).await?;
    let (people, links, link_blocks, access) = state
        .db()
        .call(move |c| {
            Ok((
                mstore::people_by_email(c)?,
                mstore::open_links(c, read_at)?,
                mstore::link_blocks(c)?,
                super::link_to_me::Access::load(c, &current.session.user, read_at)?,
            ))
        })
        .await?;
    let links: std::collections::HashMap<String, i64> = links.into_iter().collect();
    let mut mailboxes: Vec<MailboxView> = boxes
        .into_iter()
        .map(|m| {
            let mut last: Vec<SignInTime> = m
                .last_sign_in
                .iter()
                .map(|(s, t)| SignInTime {
                    service: s.clone(),
                    at: *t,
                })
                .collect();
            last.sort_by_key(|s| std::cmp::Reverse(s.at));
            MailboxView {
                person: people.get(&m.address.to_ascii_lowercase()).map(
                    |(id, name, administrator)| PersonRef {
                        id: id.clone(),
                        name: name.clone(),
                        administrator: *administrator,
                    },
                ),
                reset_link_expires_at: links.get(&m.address).copied(),
                blocked_for_link: m.state == MailboxState::SignInBlocked
                    && link_blocks.contains(&m.address),
                link_to_me: access.of(&m.address),
                address: m.address,
                name: m.name,
                domain: m.domain,
                state: m.state,
                quota_bytes: m.quota_bytes,
                used_bytes: m.used_bytes,
                messages: m.messages,
                last_sign_in: last,
                protocols: m.protocols,
            }
        })
        .collect();
    mailboxes.sort_by_key(|m| m.name.to_lowercase());
    Ok(Json(MailboxList {
        mailboxes,
        skipped,
        domain_count: domains.len(),
        domains: domains
            .iter()
            .filter(|d| d.active)
            .map(|d| DomainChoice {
                name: d.name.clone(),
                default_mailbox_bytes: d.default_mailbox_bytes,
                free_bytes: (d.max_bytes > 0).then(|| (d.max_bytes - d.given_bytes).max(0)),
            })
            .collect(),
        read_at,
    }))
}

/// One alias.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AliasView {
    /// Mailcow's id.
    pub id: i64,
    /// The address (`@domain` for a catch-all).
    pub address: String,
    /// Where its mail goes.
    pub goto: Vec<String>,
    /// A special target instead (discard, learn as spam, learn as not spam).
    pub special: Option<SpecialTarget>,
    /// On.
    pub active: bool,
}

impl From<Alias> for AliasView {
    fn from(a: Alias) -> Self {
        Self {
            id: a.id,
            address: a.address,
            goto: a.goto,
            special: a.special,
            active: a.active,
        }
    }
}

/// The aliases.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AliasList {
    /// Every alias.
    pub aliases: Vec<AliasView>,
    /// Domain aliases (see Domains).
    pub alias_domains: usize,
    /// When this was read.
    pub read_at: i64,
}

/// Every alias. Two reads.
#[utoipa::path(
    get,
    path = "/admin/mailcow/aliases",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = AliasList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_aliases(State(state): State<AppState>) -> ApiResult<Json<AliasList>> {
    let loaded = loaded_for_read(&state).await?;
    let mut aliases: Vec<AliasView> =
        client::elements(&read(&state, &loaded, Read::Aliases).await?)
            .into_iter()
            .filter_map(Alias::of)
            .map(AliasView::from)
            .collect();
    aliases.sort_by(|a, b| a.address.cmp(&b.address));
    let alias_domains = client::elements(&read(&state, &loaded, Read::AliasDomains).await?)
        .into_iter()
        .filter_map(AliasDomain::of)
        .count();
    let read_at = touch(&state, None).await?;
    Ok(Json(AliasList {
        aliases,
        alias_domains,
        read_at,
    }))
}

/// One domain (read-only in WeMailIt).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainView {
    /// The name.
    pub name: String,
    /// On.
    pub active: bool,
    /// Mailboxes.
    pub mailboxes: i64,
    /// Most mailboxes.
    pub max_mailboxes: i64,
    /// Aliases.
    pub aliases: i64,
    /// Most aliases.
    pub max_aliases: i64,
    /// Bytes used.
    pub used_bytes: i64,
    /// Bytes given to mailboxes.
    pub given_bytes: i64,
    /// The domain's quota, bytes.
    pub max_bytes: i64,
    /// The DKIM key in words, `null` when there is none or it was not read.
    pub dkim: Option<String>,
    /// Reading the DKIM key failed or ran out of time (Try Again may get it).
    pub dkim_failed: bool,
}

/// A domain alias.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AliasDomainView {
    /// The alias domain.
    pub alias_domain: String,
    /// Where its mail goes.
    pub target_domain: String,
    /// On.
    pub active: bool,
}

/// The domains.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainList {
    /// Domains.
    pub domains: Vec<DomainView>,
    /// Domain aliases.
    pub alias_domains: Vec<AliasDomainView>,
    /// Some domains' DKIM keys could not be read (`dkimFailed`).
    pub incomplete: bool,
    /// When this was read.
    pub read_at: i64,
}

/// Domains and domain aliases (read-only in WeMailIt), with each domain's DKIM
/// key length and selector (never the key). Two reads and one per domain (at
/// most 50; three at once, at most 20 s in all). A DKIM read that fails is
/// marked (`dkimFailed`); the list is still shown.
#[utoipa::path(
    get,
    path = "/admin/mailcow/domains",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = DomainList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_domains(State(state): State<AppState>) -> ApiResult<Json<DomainList>> {
    let loaded = loaded_for_read(&state).await?;
    let domains: Vec<Domain> = client::elements(&read(&state, &loaded, Read::Domains).await?)
        .into_iter()
        .filter_map(Domain::of)
        .collect();
    let alias_domains = client::elements(&read(&state, &loaded, Read::AliasDomains).await?)
        .into_iter()
        .filter_map(AliasDomain::of)
        .map(|a| AliasDomainView {
            alias_domain: a.alias_domain,
            target_domain: a.target_domain,
            active: a.active,
        })
        .collect();
    let names: Vec<String> = domains.iter().take(50).map(|d| d.name.clone()).collect();
    // `Some(None)`: no DKIM key; `None`: not read (failed or out of time).
    let dkims = read_each(names, |name| {
        let (state, loaded) = (&state, &loaded);
        async move {
            match mailcow::read_bytes(state, &loaded.target, &Read::Dkim(name)).await {
                Ok(body) => Some(client::dkim_summary(&body)),
                Err(MailcowError::NotFound) => Some(None),
                Err(_) => None,
            }
        }
    })
    .await;
    let incomplete = dkims.iter().any(Option::is_none);
    let mut dkims = dkims.into_iter();
    let mut views = Vec::new();
    for (i, d) in domains.into_iter().enumerate() {
        let read = if i < 50 {
            dkims.next().flatten()
        } else {
            Some(None)
        };
        let dkim_failed = read.is_none();
        let dkim = read.flatten();
        views.push(DomainView {
            dkim_failed,
            name: d.name,
            active: d.active,
            mailboxes: d.mailboxes,
            max_mailboxes: d.max_mailboxes,
            aliases: d.aliases,
            max_aliases: d.max_aliases,
            used_bytes: d.used_bytes,
            given_bytes: d.given_bytes,
            max_bytes: d.max_bytes,
            dkim,
        });
    }
    let read_at = touch(&state, None).await?;
    Ok(Json(DomainList {
        domains: views,
        alias_domains,
        incomplete,
        read_at,
    }))
}

/// A protocol an app password may be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppProtocol {
    /// IMAP (reading mail).
    Imap,
    /// SMTP (sending).
    Smtp,
    /// CalDAV and CardDAV.
    Dav,
    /// Exchange `ActiveSync`.
    Eas,
    /// POP3.
    Pop3,
    /// Sieve (filters).
    Sieve,
}

impl AppProtocol {
    pub(super) fn field(self) -> &'static str {
        match self {
            Self::Imap => "imap_access",
            Self::Smtp => "smtp_access",
            Self::Dav => "dav_access",
            Self::Eas => "eas_access",
            Self::Pop3 => "pop3_access",
            Self::Sieve => "sieve_access",
        }
    }

    fn of(field: &str) -> Option<Self> {
        [
            Self::Imap,
            Self::Smtp,
            Self::Dav,
            Self::Eas,
            Self::Pop3,
            Self::Sieve,
        ]
        .into_iter()
        .find(|p| p.field() == field)
    }
}

/// One app password (never the password or its hash).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppPasswordView {
    /// Mailcow's id.
    pub id: i64,
    /// The name.
    pub name: String,
    /// What it may be used for.
    pub protocols: Vec<AppProtocol>,
    /// When it was made, as Mailcow wrote it.
    pub created: String,
    /// On.
    pub active: bool,
}

impl From<AppPassword> for AppPasswordView {
    fn from(a: AppPassword) -> Self {
        Self {
            id: a.id,
            name: a.name,
            protocols: a
                .protocols
                .iter()
                .filter_map(|p| AppProtocol::of(p))
                .collect(),
            created: a.created,
            active: a.active,
        }
    }
}

/// A mailbox's app passwords.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppPasswordList {
    /// The mailbox.
    pub mailbox: String,
    /// Its app passwords.
    pub app_passwords: Vec<AppPasswordView>,
}

/// A mailbox's app passwords: name, protocols, made, state. Never the password.
#[utoipa::path(
    get,
    path = "/admin/mailcow/mailboxes/{address}/app-passwords",
    tag = "admin",
    security(("session" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    responses(
        (status = 200, description = "Read from Mailcow", body = AppPasswordList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: not a mailbox address", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_app_passwords(
    State(state): State<AppState>,
    Path(address): Path<String>,
) -> ApiResult<Json<AppPasswordList>> {
    let mailbox = mailbox_param(&address)?;
    let loaded = loaded_for_read(&state).await?;
    let list = app_passwords(&state, &loaded, &mailbox).await?;
    Ok(Json(AppPasswordList {
        mailbox,
        app_passwords: list.into_iter().map(AppPasswordView::from).collect(),
    }))
}

async fn app_passwords(
    state: &AppState,
    loaded: &Loaded,
    mailbox: &str,
) -> ApiResult<Vec<AppPassword>> {
    Ok(
        client::elements(&read(state, loaded, Read::AppPasswords(mailbox.to_owned())).await?)
            .into_iter()
            .filter_map(AppPassword::of)
            .collect(),
    )
}

/// One quarantined message: who, what, score and why. Never its text.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineView {
    /// Mailcow's id.
    pub id: i64,
    /// Sender.
    pub sender: String,
    /// Recipient.
    pub recipient: String,
    /// Subject.
    pub subject: String,
    /// Spam score.
    pub score: Option<f64>,
    /// What the filter did.
    pub action: String,
    /// A virus was found.
    pub virus: bool,
    /// When it was held, Unix seconds.
    pub created: i64,
    /// The spam filter's main reasons (`null`: not read for this item).
    pub reasons: Option<Vec<Reason>>,
    /// Reading this item's reasons failed or ran out of time (Try Again may
    /// get them); `false` for items past the newest 25, which are not read.
    pub reasons_failed: bool,
}

/// The quarantine.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineList {
    /// Newest first.
    pub items: Vec<QuarantineView>,
    /// Some items' reasons could not be read (`reasonsFailed`).
    pub incomplete: bool,
    /// When this was read.
    pub read_at: i64,
}

/// The quarantine: sender, recipient, subject, score and the spam filter's
/// reasons. Reasons come only with the whole message in Mailcow's answer, so
/// the server reads the newest 25 items (3 at once, at most 20 s and 24 MiB in
/// all), keeps only the reasons and drops the rest of the answer (the message
/// is never stored, logged or sent to the browser). An item that cannot be read
/// is marked (`reasonsFailed`); the list is still shown.
#[utoipa::path(
    get,
    path = "/admin/mailcow/quarantine",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = QuarantineList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_quarantine(State(state): State<AppState>) -> ApiResult<Json<QuarantineList>> {
    let loaded = loaded_for_read(&state).await?;
    let mut items: Vec<QuarantineItem> =
        client::elements(&read(&state, &loaded, Read::Quarantine).await?)
            .into_iter()
            .filter_map(QuarantineItem::of)
            .collect();
    items.sort_by_key(|q| std::cmp::Reverse(q.created));
    let ids: Vec<i64> = items
        .iter()
        .take(client::QUARANTINE_REASONS_READ)
        .map(|q| q.id)
        .collect();
    // Each item's answer carries the whole message: a few at once, within an
    // overall time and size budget. An item that fails is marked, not the page.
    let budget = std::sync::atomic::AtomicUsize::new(ITEM_READS_BYTES);
    let read_reasons = read_each(ids, |id| {
        let (state, loaded, budget) = (&state, &loaded, &budget);
        async move {
            if budget.load(std::sync::atomic::Ordering::Relaxed) == 0 {
                return None;
            }
            let body = mailcow::read_bytes(state, &loaded.target, &Read::QuarantineItem(id))
                .await
                .ok()?;
            let left = budget.load(std::sync::atomic::Ordering::Relaxed);
            budget.store(
                left.saturating_sub(body.len()),
                std::sync::atomic::Ordering::Relaxed,
            );
            Some(client::quarantine_reasons(&body))
        }
    })
    .await;
    let incomplete = read_reasons.iter().any(Option::is_none);
    let mut read_reasons = read_reasons.into_iter();
    let mut views = Vec::with_capacity(items.len());
    for (i, q) in items.into_iter().enumerate() {
        let tried = i < client::QUARANTINE_REASONS_READ;
        let reasons = if tried {
            read_reasons.next().flatten()
        } else {
            None
        };
        let reasons_failed = tried && reasons.is_none();
        views.push(QuarantineView {
            reasons_failed,
            id: q.id,
            sender: q.sender,
            recipient: q.recipient,
            subject: q.subject,
            score: q.score,
            action: q.action,
            virus: q.virus,
            created: q.created,
            reasons,
        });
    }
    let read_at = touch(&state, None).await?;
    Ok(Json(QuarantineList {
        items: views,
        incomplete,
        read_at,
    }))
}

/// How long the per-item reads of one page (quarantine reasons, DKIM) may take
/// in all; items not read by then are marked.
const ITEM_READS_SECONDS: u64 = 20;
/// Bytes the quarantine item reads of one page may pull through the server.
const ITEM_READS_BYTES: usize = 24 * 1024 * 1024;
/// Runs `read` for every key, three at once (Mailcow is asked at most four
/// things at once in all), within [`ITEM_READS_SECONDS`].
/// `None` for a key whose read failed or was not reached in time.
async fn read_each<K, T, F, Fut>(keys: Vec<K>, read: F) -> Vec<Option<T>>
where
    K: Clone,
    F: Fn(K) -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    use std::sync::atomic::{AtomicUsize, Ordering};
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(ITEM_READS_SECONDS);
    let next = AtomicUsize::new(0);
    let out: std::sync::Mutex<Vec<Option<T>>> =
        std::sync::Mutex::new((0..keys.len()).map(|_| None).collect());
    let worker = || async {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(k) = keys.get(i) else { break };
            let r = tokio::time::timeout_at(deadline, read(k.clone()))
                .await
                .ok()
                .flatten();
            out.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[i] = r;
        }
    };
    tokio::join!(worker(), worker(), worker());
    out.into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A recipient of a queued message and why it waits.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueRecipient {
    /// The address.
    pub address: String,
    /// Why it waits, as Postfix says it.
    pub reason: String,
}

/// One queued message (never its text).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    /// Postfix's queue id.
    pub queue_id: String,
    /// Which queue.
    pub queue_name: String,
    /// Arrived, Unix seconds.
    pub arrival: i64,
    /// Bytes.
    pub size: i64,
    /// Sender.
    pub sender: String,
    /// Recipients.
    pub recipients: Vec<QueueRecipient>,
}

/// The mail queue.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueList {
    /// Oldest first.
    pub items: Vec<QueueView>,
    /// When this was read.
    pub read_at: i64,
}

/// The mail queue: mail Mailcow accepted but has not delivered yet.
#[utoipa::path(
    get,
    path = "/admin/mailcow/queue",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Read from Mailcow", body = QueueList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_queue(State(state): State<AppState>) -> ApiResult<Json<QueueList>> {
    let loaded = loaded_for_read(&state).await?;
    let mut items: Vec<QueueView> =
        client::elements(&read(&state, &loaded, Read::MailQueue).await?)
            .into_iter()
            .filter_map(QueueItem::of)
            .map(|q| QueueView {
                queue_id: q.queue_id,
                queue_name: q.queue_name,
                arrival: q.arrival,
                size: q.size,
                sender: q.sender,
                recipients: q
                    .recipients
                    .into_iter()
                    .map(|(address, reason)| QueueRecipient { address, reason })
                    .collect(),
            })
            .collect();
    items.sort_by_key(|q| q.arrival);
    let read_at = touch(&state, None).await?;
    Ok(Json(QueueList { items, read_at }))
}

/// One log line.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogLineView {
    /// Unix seconds.
    pub time: i64,
    /// How serious.
    pub level: LogLevel,
    /// The text.
    pub text: String,
}

/// One log.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogView {
    /// Which log.
    pub kind: LogKind,
    /// The last 100 lines, newest first.
    pub lines: Vec<LogLineView>,
    /// When this was read.
    pub read_at: i64,
}

/// The last 100 lines of one of Mailcow's logs (read-only; nothing is stored).
#[utoipa::path(
    get,
    path = "/admin/mailcow/logs/{kind}",
    tag = "admin",
    security(("session" = [])),
    params(("kind" = LogKind, Path, description = "`postfix`, `dovecot`, `spam_filter` or `api`")),
    responses(
        (status = 200, description = "Read from Mailcow", body = LogView),
        (status = 400, description = "`invalid_body`: unknown log", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up` or `mailcow_key_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn get_log(
    State(state): State<AppState>,
    Path(kind): Path<LogKind>,
) -> ApiResult<Json<LogView>> {
    let loaded = loaded_for_read(&state).await?;
    let value = read(&state, &loaded, Read::Logs(kind)).await?;
    let mut lines: Vec<LogLineView> = client::log_lines(kind, &value)
        .into_iter()
        .map(|l| LogLineView {
            time: l.time,
            level: l.level,
            text: l.text,
        })
        .collect();
    lines.sort_by_key(|l| std::cmp::Reverse(l.time));
    let read_at = touch(&state, None).await?;
    Ok(Json(LogView {
        kind,
        lines,
        read_at,
    }))
}

/// Changes made through WeMailIt.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeList {
    /// The latest 200 `mailcow.*` audit entries, newest first.
    pub entries: Vec<AuditEntry>,
}

/// Every Mailcow change and attempt made through WeMailIt (the `mailcow.*`
/// audit entries). Does not contact Mailcow.
#[utoipa::path(
    get,
    path = "/admin/mailcow/changes",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "The entries", body = ChangeList),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_changes(State(state): State<AppState>) -> ApiResult<Json<ChangeList>> {
    let entries = state.db().call(|c| mstore::changes(c, 200)).await?;
    Ok(Json(ChangeList { entries }))
}

// ---------------------------------------------------------------------------
// Mailbox changes
// ---------------------------------------------------------------------------

/// Reads one mailbox (the state before a change).
pub(super) async fn current_mailbox(
    state: &AppState,
    loaded: &Loaded,
    mailbox: &str,
) -> Result<Mailbox, MailcowError> {
    let value = mailcow::read(state, &loaded.target, &Read::Mailbox(mailbox.to_owned())).await?;
    let mut found = client::elements(&value);
    if value.get("username").is_some() {
        found.push(&value);
    }
    found
        .into_iter()
        .filter_map(Mailbox::of)
        .find(|m| m.address == mailbox)
        .ok_or(MailcowError::NotFound)
}

/// A new mailbox.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddMailboxInput {
    /// The part before `@`.
    pub local_part: String,
    /// The domain (one of Mailcow's).
    pub domain: String,
    /// The name.
    pub name: String,
    /// Quota in MiB, at least 1 (Mailcow may read 0 as "no limit", so 0 is
    /// refused).
    pub quota_mib: u64,
    /// Also add a WeMailIt person (role User, no password) with this address.
    #[serde(default)]
    pub add_person: bool,
}

/// A mailbox was added.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxAdded {
    /// The address.
    pub address: String,
    /// The one-time link's token, **shown once**: the person opens
    /// `/mailbox-password#<token>` within 24 hours to choose the password.
    /// Until then nobody can sign in to the mailbox.
    pub link_token: String,
    /// When the link ends.
    pub link_expires_at: i64,
    /// The server's configured public address to build the link on (`null`:
    /// none configured).
    pub link_base: Option<String>,
    /// A WeMailIt person was added.
    pub person_added: bool,
    /// Why the person was not added, when asked (`email_taken`).
    pub person_not_added: Option<String>,
}

/// Adds a mailbox with a random password nobody sees and sign-in blocked
/// (`active: 2`, `force_pw_update: 0`) until the person sets a password with the
/// one-time link returned here. Optionally adds a WeMailIt person (role User, no
/// password).
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = AddMailboxInput,
    responses(
        (status = 200, description = "Added", body = MailboxAdded),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // checks, the mailbox, the link and the person, in order
pub async fn add_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<AddMailboxInput>,
) -> ApiResult<Json<MailboxAdded>> {
    let local = input.local_part.trim().to_owned();
    let domain = input.domain.trim().to_ascii_lowercase();
    let address = format!("{local}@{domain}");
    let name: String = input.name.trim().chars().take(200).collect();
    // Mailcow's own rule for a new mailbox's local part.
    let local_ok = local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !local_ok || !client::valid_mailbox(&address) {
        return Err(field(
            "localPart",
            "invalid",
            "Use letters, digits, dots, dashes and underscores.",
        ));
    }
    if name.is_empty() {
        return Err(field("name", "required", "Enter a name."));
    }
    check_quota(input.quota_mib)?;
    let loaded = require_change(&state, &current, ip).await?;
    let who = actor(&current, ip);
    let key = client::normalise_address(&address);
    let _lock = state.mailcow().lock_mailbox(&key).await;
    // Try Again after an unknown outcome: read first. If the mailbox is there
    // (still blocked, as WeMailIt adds it), the first attempt worked: go on to
    // the link instead of adding it twice.
    let k2 = key.clone();
    let pending = state
        .db()
        .call(move |c| mstore::link_block(c, &k2))
        .await?
        .is_some_and(|b| b.add_unconfirmed);
    let found_on_try_again = if pending {
        match current_mailbox(&state, &loaded, &key).await {
            Ok(m) if m.state == MailboxState::SignInBlocked => true,
            Ok(_) => {
                // Changed since (in Mailcow): not WeMailIt's block any more.
                forget_link_block(&state, &key).await?;
                return Err(api_error(MailcowError::Refused(client::Refusal {
                    key: "object_exists".into(),
                    text: "That address already exists in Mailcow.".into(),
                })));
            }
            Err(MailcowError::NotFound) => false,
            Err(e) => return Err(api_error(e)),
        }
    } else {
        false
    };
    if found_on_try_again {
        finish(
            &state,
            who.clone(),
            "mailcow.mailbox.added",
            address.clone(),
            json!({ "quotaMib": input.quota_mib, "foundOnTryAgain": true }),
            Ok(()),
        )
        .await?;
    } else {
        // Recorded before Add is sent: an unknown outcome is then found by
        // Try Again, and the link carries the block (it lifts it when used).
        let (k2, now) = (key.clone(), state.clock().now());
        state
            .db()
            .call(move |c| mstore::set_link_block(c, &k2, true, now))
            .await?;
        // A random password nobody sees: sign-in stays blocked until the link is used.
        let unseen = Zeroizing::new(b64url(&random_bytes::<24>()?) + "-Aa1");
        let body = json!({
            "local_part": local,
            "domain": domain,
            "name": name,
            "quota": input.quota_mib,
            "password": unseen.as_str(),
            "password2": unseen.as_str(),
            "active": MailboxState::SignInBlocked.active(),
            "force_pw_update": 0,
        });
        drop(unseen);
        let result = mailcow::write(&state, &loaded, Write::AddMailbox, &body).await;
        drop(body);
        if matches!(result, Err(ref e) if !matches!(e, MailcowError::OutcomeUnknown)) {
            forget_link_block(&state, &key).await?;
        }
        finish(
            &state,
            who.clone(),
            "mailcow.mailbox.added",
            address.clone(),
            json!({ "quotaMib": input.quota_mib }),
            result,
        )
        .await?;
    }
    let now = state.clock().now();
    let token = Token::generate()?;
    let hash = token.hash;
    let add_person = input.add_person;
    let (a2, n2, who2) = (key.clone(), name.clone(), who.clone());
    let (person_added, person_not_added) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            mstore::set_link_block(&tx, &a2, false, now)?;
            mstore::insert_link(
                &tx,
                &hash,
                &a2,
                &who2.email,
                true,
                now,
                now + mailcow::LINK_SECONDS,
            )?;
            audit_detail(
                &tx,
                &who2,
                "mailcow.mailbox.password_link",
                json!({ "target": a2, "result": "done", "blockedSignIn": true }),
                now,
            )?;
            let mut added = false;
            let mut not_added = None;
            if add_person {
                let email = crate::settings::normalize_email(&a2).unwrap_or_else(|| a2.clone());
                if mstore::email_taken(&tx, &email)? {
                    not_added = Some("email_taken".to_owned());
                } else {
                    let public_id = new_public_id()?;
                    store::insert_user(
                        &tx,
                        &NewUser {
                            public_id: &public_id,
                            email: &email,
                            name: &n2,
                            role: Role::User,
                            two_step_setup_required: false,
                        },
                        now,
                    )?;
                    audit_detail(
                        &tx,
                        &who2,
                        "admin.person_added",
                        json!({ "target": email, "via": "mailcow", "role": "user" }),
                        now,
                    )?;
                    added = true;
                }
            }
            tx.commit()?;
            Ok((added, not_added))
        })
        .await?;
    Ok(Json(MailboxAdded {
        address,
        link_token: token.value.to_string(),
        link_expires_at: now + mailcow::LINK_SECONDS,
        link_base: state.public_origin().map(str::to_owned),
        person_added,
        person_not_added,
    }))
}

/// The sign-in state to set.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailboxStateInput {
    /// `allowed` (Allow Sign-In, Turn On Mailbox), `sign_in_blocked` (Block
    /// Sign-In: mail still arrives) or `turned_off` (Turn Off Mailbox: mail is
    /// refused, every message kept).
    pub state: MailboxState,
}

/// Blocks or allows sign-in, or turns a mailbox off or on. Reads the mailbox
/// first and sends nothing when it already is so (`already`), so Try Again
/// after an unknown outcome never changes twice. Block Sign-In is not instant:
/// open sessions stay until they end, and Mailcow may accept a cached sign-in
/// for about 5 minutes.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/state",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = MailboxStateInput,
    responses(
        (status = 200, description = "Done or already so", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn set_mailbox_state(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<MailboxStateInput>,
) -> ApiResult<Json<ChangeDone>> {
    let mailbox = mailbox_param(&address)?;
    let loaded = require_change(&state, &current, ip).await?;
    let (action, withdraw) = match input.state {
        MailboxState::Allowed => ("mailcow.mailbox.sign_in_allowed", None),
        MailboxState::SignInBlocked => (
            "mailcow.mailbox.sign_in_blocked",
            Some(mstore::Withdrawal::SignInBlocked),
        ),
        MailboxState::TurnedOff => (
            "mailcow.mailbox.turned_off",
            Some(mstore::Withdrawal::TurnedOff),
        ),
    };
    // In order with a password being set through a link for this mailbox.
    let _lock = state.mailcow().lock_mailbox(&mailbox).await;
    // Blocking or turning off takes every open link away first, whatever
    // Mailcow answers (also when it is already so): a link made earlier must
    // not undo the administrator's block.
    let links_withdrawn = if let Some(why) = withdraw {
        withdraw_mailbox_links(&state, actor(&current, ip), &mailbox, why, None).await?
    } else {
        // Allowing sign-in is the administrator's decision too: a block
        // set later is never taken for a link's.
        forget_link_block(&state, &mailbox).await?;
        0
    };
    let result = async {
        let m = current_mailbox(&state, &loaded, &mailbox).await?;
        if m.state == input.state {
            return Ok(ChangeResult::Already);
        }
        mailcow::write(
            &state,
            &loaded,
            Write::EditMailbox,
            &client::mailbox_active(&mailbox, input.state.active()),
        )
        .await?;
        Ok(ChangeResult::Done)
    }
    .await;
    if matches!(result, Ok(ChangeResult::Already)) {
        return Ok(Json(ChangeDone {
            result: ChangeResult::Already,
            links_withdrawn,
        }));
    }
    let r = finish(
        &state,
        actor(&current, ip),
        action,
        mailbox,
        json!({}),
        result,
    )
    .await?;
    Ok(Json(ChangeDone {
        result: r,
        links_withdrawn,
    }))
}

/// Withdraws the mailbox's open Reset Password link: it stops working at once
/// (the row is kept for the record). Does not contact Mailcow, so it works
/// also with changes switched off. A sign-in block the link made stays: a new
/// link carries it (using that link allows sign-in), or an administrator
/// allows sign-in. `already` when no link was open.
///
/// Works from the recovery sign-in too, on the terms of Make Link there: a
/// fresh "Confirm It Is You", only the mailbox of a person who is not an
/// administrator (409 otherwise, the administrator's own included), and the
/// audit entry has `fromRecoverySignIn: true`.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/password-link/withdraw",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    responses(
        (status = 200, description = "Withdrawn, or no link was open (`already`)", body = ChangeDone),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required` (the recovery sign-in)", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: from the recovery sign-in, not the mailbox of a person who is not an administrator (your own included)", body = ApiError),
    )
)]
pub async fn withdraw_password_link(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
) -> ApiResult<Json<ChangeDone>> {
    // Allowed from the recovery sign-in on the terms of Make Link there (a
    // fresh proof, never the administrator's own mailbox), so a link made by
    // mistake can be withdrawn at once. Withdrawing only takes power away and
    // never contacts Mailcow, so, as from a normal sign-in, the Mailcow gate
    // does not apply.
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let mailbox = if from_recovery {
        recovery_mailbox(
            &state,
            &current,
            &address,
            "You cannot withdraw your own mailbox's link from the recovery sign-in.",
        )
        .await?
    } else {
        mailbox_param(&address)?
    };
    let _lock = state.mailcow().lock_mailbox(&mailbox).await;
    let n = withdraw_mailbox_links(
        &state,
        actor(&current, ip),
        &mailbox,
        mstore::Withdrawal::Withdrawn,
        Some(from_recovery),
    )
    .await?;
    Ok(Json(ChangeDone {
        result: if n > 0 {
            ChangeResult::Done
        } else {
            ChangeResult::Already
        },
        links_withdrawn: n,
    }))
}

/// A mailbox's name and quota.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailboxEditInput {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// A new quota in MiB, at least 1.
    #[serde(default)]
    pub quota_mib: Option<u64>,
}

/// A quota of 1 MiB to 10 TB: never 0, which Mailcow may read as "no limit".
fn check_quota(mib: u64) -> ApiResult<()> {
    if mib < 1 {
        return Err(field(
            "quotaMib",
            "too_small",
            "Enter a quota of at least 1 MiB.",
        ));
    }
    if mib > 10_000_000 {
        return Err(field("quotaMib", "too_large", "Enter a smaller quota."));
    }
    Ok(())
}

/// Changes a mailbox's name or quota.
#[utoipa::path(
    put,
    path = "/admin/mailcow/mailboxes/{address}",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = MailboxEditInput,
    responses(
        (status = 200, description = "Done", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn edit_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<MailboxEditInput>,
) -> ApiResult<Json<ChangeDone>> {
    let mailbox = mailbox_param(&address)?;
    let mut attr = serde_json::Map::new();
    let mut extra = serde_json::Map::new();
    if let Some(name) = &input.name {
        let name: String = name.trim().chars().take(200).collect();
        if name.is_empty() {
            return Err(field("name", "required", "Enter a name."));
        }
        attr.insert("name".into(), name.into());
        extra.insert("name".into(), true.into());
    }
    if let Some(q) = input.quota_mib {
        check_quota(q)?;
        attr.insert("quota".into(), q.into());
        extra.insert("quotaMib".into(), q.into());
    }
    if attr.is_empty() {
        return Err(field("name", "required", "Change the name or the quota."));
    }
    let loaded = require_change(&state, &current, ip).await?;
    let body = json!({ "items": [mailbox], "attr": attr });
    let result = mailcow::write(&state, &loaded, Write::EditMailbox, &body).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.mailbox.changed",
        mailbox,
        Value::Object(extra),
        result,
    )
    .await?;
    Ok(done())
}

/// Sets access by protocol. Only the fields sent are changed; `ActiveSync` and
/// CalDAV/CardDAV only on a Mailcow that reports them.
#[utoipa::path(
    put,
    path = "/admin/mailcow/mailboxes/{address}/protocols",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = Protocols,
    responses(
        (status = 200, description = "Done", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn set_protocols(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<Protocols>,
) -> ApiResult<Json<ChangeDone>> {
    let mailbox = mailbox_param(&address)?;
    let mut attr = serde_json::Map::new();
    for (k, v) in [
        ("imap_access", input.imap),
        ("pop3_access", input.pop3),
        ("smtp_access", input.smtp),
        ("sieve_access", input.sieve),
        ("sogo_access", input.sogo),
        ("eas_access", input.eas),
        ("dav_access", input.dav),
    ] {
        if let Some(on) = v {
            attr.insert(k.into(), u8::from(on).into());
        }
    }
    if attr.is_empty() {
        return Err(field("imap", "required", "Choose the access to save."));
    }
    let loaded = require_change(&state, &current, ip).await?;
    // Only settings this Mailcow reports (ActiveSync and CalDAV/CardDAV from
    // 2026-01): an older one may answer success and do nothing.
    let m = current_mailbox(&state, &loaded, &mailbox)
        .await
        .map_err(api_error)?;
    for (name, sent, reported) in [
        ("imap", input.imap, m.protocols.imap),
        ("pop3", input.pop3, m.protocols.pop3),
        ("smtp", input.smtp, m.protocols.smtp),
        ("sieve", input.sieve, m.protocols.sieve),
        ("sogo", input.sogo, m.protocols.sogo),
        ("eas", input.eas, m.protocols.eas),
        ("dav", input.dav, m.protocols.dav),
    ] {
        if sent.is_some() && reported.is_none() {
            return Err(field(
                name,
                "not_reported",
                "This Mailcow does not report this setting, so WeMailIt does not change it.",
            ));
        }
    }
    let extra = Value::Object(attr.clone());
    let body = json!({ "items": [mailbox], "attr": attr });
    let result = mailcow::write(&state, &loaded, Write::EditMailbox, &body).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.mailbox.protocols",
        mailbox,
        json!({ "access": extra }),
        result,
    )
    .await?;
    Ok(done())
}

/// A Reset Password link.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasswordLinkInput {
    /// Block sign-in until the new password is set (on by default in the page).
    pub block_sign_in: bool,
}

/// A Reset Password link was made.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLinkCreated {
    /// The link's token, **shown once**: the person opens
    /// `/mailbox-password#<token>`.
    pub link_token: String,
    /// When it ends (24 hours).
    pub expires_at: i64,
    /// Sign-in is blocked until this link is used, and using it allows sign-in
    /// again (a block this link made, or one WeMailIt made for an earlier link
    /// or Add Mailbox and carried forward).
    pub blocked_sign_in: bool,
    /// An administrator blocked sign-in: it stays blocked after the password
    /// is set, until an administrator allows it.
    pub stays_blocked: bool,
    /// The server's configured public address (`WEMAILIT_PUBLIC_URL`) to build
    /// the link on, so it works for the person whatever address the
    /// administrator uses; `null` when none is configured.
    pub link_base: Option<String>,
}

/// The first checks of a Reset Password link change from the recovery sign-in
/// (Make Link and Withdraw Link): a fresh "Confirm It Is You", a valid address,
/// and never the administrator's own mailbox (409 with `own_message`). Own
/// means the administrator's WeMailIt address, or any mail account linked to
/// their own person (Link Mailbox or Mailbox Login, linked or unlinked, kept in
/// the mail engine or only in the link record; not one linked with Link To Me,
/// which is somebody else's), each compared with the domain
/// in every IDNA form ([`client::same_mailbox_any_form`]). If the mail engine
/// cannot list the accounts the change is refused (fails closed). Then the
/// mailbox must be a WeMailIt person's who is not an administrator (409
/// otherwise: another administrator's, a shared one, one without a person).
async fn recovery_mailbox(
    state: &AppState,
    current: &CurrentSession,
    address: &str,
    own_message: &str,
) -> ApiResult<String> {
    super::account::require_proof(current, state.clock().now())?;
    let mailbox = mailbox_param(address)?;
    let own = || AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, own_message);
    let user = &current.session.user;
    if client::same_mailbox_any_form(&mailbox, &user.email) {
        return Err(own());
    }
    let user_id = user.id;
    let owner = crate::mail::owner_of(&user.public_id)?;
    let o = owner.as_str().to_owned();
    let (linked, not_own): (Vec<String>, Vec<i64>) = state
        .db()
        .call(move |c| {
            Ok((
                store::links::emails_of_person(c, user_id)?,
                store::links::administrator_accounts(c, &o)?,
            ))
        })
        .await?;
    if linked
        .iter()
        .any(|e| client::same_mailbox_any_form(&mailbox, e))
    {
        return Err(own());
    }
    let accounts = state
        .engine()
        .for_owner(owner)
        .accounts()
        .await
        .map_err(|e| anyhow::anyhow!("listing accounts: {}", e.code.as_str()))?;
    if accounts
        .iter()
        .filter(|a| !not_own.contains(&a.id.0))
        .any(|a| client::same_mailbox_any_form(&mailbox, &a.config.email))
    {
        return Err(own());
    }
    // Only the mailbox of a person who is not an administrator (owner's
    // decision, security review M1): not another administrator's, not a shared
    // mailbox, not one without a WeMailIt person. A person's mailbox is their
    // WeMailIt address or one in their link records; any administrator having
    // it is enough to refuse.
    let people = state
        .db()
        .call(|c| store::links::addresses_with_role(c))
        .await?;
    let owners: Vec<bool> = people
        .into_iter()
        .filter(|(address, _)| client::same_mailbox_any_form(&mailbox, address))
        .map(|(_, admin)| admin)
        .collect();
    if owners.is_empty() || owners.iter().any(|admin| *admin) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            NOT_A_PERSONS_MAILBOX,
        ));
    }
    Ok(mailbox)
}

/// The `409` of a Reset Password link change from the recovery sign-in for a
/// mailbox that is not a non-administrator person's.
const NOT_A_PERSONS_MAILBOX: &str = "From the recovery sign-in this works only for the mailbox \
     of a person who is not an administrator. Sign in normally to do this.";

/// The gate of Reset Password. Allowed from the recovery sign-in (owner's
/// decision, 2026-12-05: an administrator can always recover another person's
/// account). From there: [`recovery_mailbox`] (a fresh proof, as for Reset of
/// two-step verification, and only a non-administrator person's mailbox); then
/// every other check of the gate. From a normal sign-in: the usual gate.
async fn password_link_gate(
    state: &AppState,
    current: &CurrentSession,
    ip: std::net::IpAddr,
    address: &str,
) -> ApiResult<(String, Loaded)> {
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let mailbox = if from_recovery {
        recovery_mailbox(
            state,
            current,
            address,
            "You cannot reset your own mailbox password from the recovery sign-in.",
        )
        .await?
    } else {
        mailbox_param(address)?
    };
    let loaded = if from_recovery {
        require_change_checks(state, current, ip).await?
    } else {
        require_change(state, current, ip).await?
    };
    Ok((mailbox, loaded))
}

/// Makes a one-time Reset Password link (24 hours; earlier unused links of the
/// mailbox stop working). With `blockSignIn`, an allowed mailbox's sign-in is
/// blocked (`active: 2`) now and allowed again when the password is set. A
/// mailbox already blocked by WeMailIt for a link (Add Mailbox or an earlier
/// link) keeps that block on the new link, so using it allows sign-in; a block
/// an administrator set stays (`staysBlocked`). A turned-off mailbox gets no
/// link. WeMailIt never sees or keeps the password.
///
/// Works from the recovery sign-in too (an administrator can always recover
/// another person's account): there it needs a fresh "Confirm It Is You" every
/// time (the session's Mailcow confirmation is not enough), works only for the
/// mailbox of a WeMailIt person who is not an administrator (409 for the
/// administrator's own mailbox, another administrator's, a shared one or one
/// without a person), and the audit entry has `fromRecoverySignIn: true`.
/// Withdraw Link works there on the same terms; every other Mailcow change
/// stays refused.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/password-link",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = PasswordLinkInput,
    responses(
        (status = 200, description = "Made", body = PasswordLinkCreated),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict` (the mailbox is turned off; or, from the recovery sign-in, it is not the mailbox of a person who is not an administrator, your own included), `mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn password_link(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<PasswordLinkInput>,
) -> ApiResult<Json<PasswordLinkCreated>> {
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let (mailbox, loaded) = password_link_gate(&state, &current, ip, &address).await?;
    let who = actor(&current, ip);
    let _lock = state.mailcow().lock_mailbox(&mailbox).await;
    let m = current_mailbox(&state, &loaded, &mailbox)
        .await
        .map_err(api_error)?;
    if m.state == MailboxState::TurnedOff {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "This mailbox is turned off. Turn it on first.",
        ));
    }
    // Whose block is it? A block WeMailIt set for a link (Add Mailbox, an
    // earlier link, or a block write whose answer was lost) is carried to the
    // new link and lifted when it is used; a block an administrator set is
    // never lifted by a link.
    let m2 = mailbox.clone();
    let link_block = state.db().call(move |c| mstore::link_block(c, &m2)).await?;
    let blocks = match m.state {
        MailboxState::SignInBlocked => link_block.is_some(),
        _ if input.block_sign_in => {
            // Recorded before the block is sent, so an unknown outcome is
            // carried by Try Again.
            let (m2, now) = (mailbox.clone(), state.clock().now());
            state
                .db()
                .call(move |c| mstore::set_link_block(c, &m2, false, now))
                .await?;
            let result = mailcow::write(
                &state,
                &loaded,
                Write::EditMailbox,
                &client::mailbox_active(&mailbox, MailboxState::SignInBlocked.active()),
            )
            .await;
            if matches!(
                result,
                Err(ref e) if !matches!(e, MailcowError::OutcomeUnknown)
            ) {
                // Known not sent or refused: the mailbox is not blocked.
                forget_link_block(&state, &mailbox).await?;
            }
            finish(
                &state,
                who.clone(),
                "mailcow.mailbox.sign_in_blocked",
                mailbox.clone(),
                json!({ "for": "password_link", "fromRecoverySignIn": from_recovery }),
                result,
            )
            .await?;
            true
        }
        _ => {
            // Allowed: an old link block is stale.
            if link_block.is_some() {
                forget_link_block(&state, &mailbox).await?;
            }
            false
        }
    };
    let stays_blocked = m.state == MailboxState::SignInBlocked && !blocks;
    let now = state.clock().now();
    let token = Token::generate()?;
    let hash = token.hash;
    let m2 = mailbox.clone();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            mstore::insert_link(
                &tx,
                &hash,
                &m2,
                &who.email,
                blocks,
                now,
                now + mailcow::LINK_SECONDS,
            )?;
            audit_detail(
                &tx,
                &who,
                "mailcow.mailbox.password_link",
                json!({
                    "target": m2, "result": "done", "blockedSignIn": blocks,
                    "staysBlocked": stays_blocked, "fromRecoverySignIn": from_recovery
                }),
                now,
            )?;
            Ok(tx.commit()?)
        })
        .await?;
    Ok(Json(PasswordLinkCreated {
        link_token: token.value.to_string(),
        expires_at: now + mailcow::LINK_SECONDS,
        blocked_sign_in: blocks,
        stays_blocked,
        link_base: state.public_origin().map(str::to_owned),
    }))
}

// ---------------------------------------------------------------------------
// Aliases
// ---------------------------------------------------------------------------

/// Where an alias's mail goes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AliasTargetsInput {
    /// Addresses (at least one), unless `special` is set.
    #[serde(default)]
    pub goto: Vec<String>,
    /// A special target instead.
    #[serde(default)]
    pub special: Option<SpecialTarget>,
}

/// A new alias.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddAliasInput {
    /// The alias address.
    pub address: String,
    /// Addresses (at least one), unless `special` is set.
    #[serde(default)]
    pub goto: Vec<String>,
    /// A special target instead.
    #[serde(default)]
    pub special: Option<SpecialTarget>,
}

fn targets(
    goto: &[String],
    special: Option<SpecialTarget>,
) -> ApiResult<serde_json::Map<String, Value>> {
    let mut attr = serde_json::Map::new();
    if let Some(s) = special {
        // Mailcow keeps the special target and drops typed addresses sent
        // with it: never report a change that would be dropped.
        if goto.iter().any(|t| !t.trim().is_empty()) {
            return Err(field(
                "goto",
                "invalid",
                "Choose either addresses or a special target, not both.",
            ));
        }
        attr.insert(s.flag().into(), 1.into());
        return Ok(attr);
    }
    let mut list = Vec::new();
    for t in goto {
        let t = client::normalise_address(t);
        if t.is_empty() {
            continue;
        }
        if !client::valid_target(&t) {
            return Err(field(
                "goto",
                "invalid",
                "Enter email addresses separated by commas.",
            ));
        }
        if !list.contains(&t) {
            list.push(t);
        }
    }
    if list.is_empty() || list.len() > 200 {
        return Err(field("goto", "required", "Enter at least one address."));
    }
    attr.insert("goto".into(), list.join(",").into());
    Ok(attr)
}

/// Adds an alias (on, visible in SOGo, sending as it allowed, as Mailcow's own
/// page makes them).
#[utoipa::path(
    post,
    path = "/admin/mailcow/aliases",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = AddAliasInput,
    responses(
        (status = 200, description = "Added", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn add_alias(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<AddAliasInput>,
) -> ApiResult<Json<ChangeDone>> {
    let address = client::normalise_address(&input.address);
    if !client::valid_mailbox(&address) {
        return Err(field(
            "address",
            "invalid",
            "Enter an address like sales@example.com.",
        ));
    }
    let mut attr = targets(&input.goto, input.special)?;
    let loaded = require_change(&state, &current, ip).await?;
    attr.insert("address".into(), address.clone().into());
    attr.insert("active".into(), 1.into());
    attr.insert("sogo_visible".into(), 1.into());
    attr.insert("sender_allowed".into(), 1.into());
    let extra = json!({ "goto": attr.get("goto").cloned().unwrap_or(Value::Null), "special": input.special });
    let result = mailcow::write(&state, &loaded, Write::AddAlias, &Value::Object(attr)).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.alias.added",
        address,
        extra,
        result,
    )
    .await?;
    Ok(done())
}

async fn current_alias(state: &AppState, loaded: &Loaded, id: i64) -> Result<Alias, MailcowError> {
    let value = mailcow::read(state, &loaded.target, &Read::Aliases).await?;
    client::elements(&value)
        .into_iter()
        .filter_map(Alias::of)
        .find(|a| a.id == id)
        .ok_or(MailcowError::NotFound)
}

/// Changes where an alias's mail goes. Its on/off state is kept.
#[utoipa::path(
    put,
    path = "/admin/mailcow/aliases/{id}",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("id" = i64, Path, description = "Mailcow's alias id")),
    request_body = AliasTargetsInput,
    responses(
        (status = 200, description = "Done", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn edit_alias(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<AliasTargetsInput>,
) -> ApiResult<Json<ChangeDone>> {
    let mut attr = targets(&input.goto, input.special)?;
    let loaded = require_change(&state, &current, ip).await?;
    let alias = current_alias(&state, &loaded, id)
        .await
        .map_err(api_error)?;
    if !alias.goto_whole {
        // The page showed a list WeMailIt could not read whole: saving it would
        // drop targets the administrator never saw.
        return Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "WeMailIt cannot read this alias's targets whole, so it does not change them. \
             Change them in Mailcow.",
        ));
    }
    attr.insert("active".into(), u8::from(alias.active).into());
    let extra = json!({ "goto": attr.get("goto").cloned().unwrap_or(Value::Null), "special": input.special });
    let body = json!({ "items": [id], "attr": attr });
    let result = mailcow::write(&state, &loaded, Write::EditAlias, &body).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.alias.changed",
        alias.address,
        extra,
        result,
    )
    .await?;
    Ok(done())
}

/// On or off.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActiveInput {
    /// On or off.
    pub active: bool,
}

/// Turns an alias off (mail to it is refused from then on) or on. Reads it
/// first and sends its targets again (Mailcow resets a discard or learn flag
/// that is not sent).
#[utoipa::path(
    post,
    path = "/admin/mailcow/aliases/{id}/state",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("id" = i64, Path, description = "Mailcow's alias id")),
    request_body = ActiveInput,
    responses(
        (status = 200, description = "Done or already so", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn set_alias_state(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(id): Path<i64>,
    ApiJson(input): ApiJson<ActiveInput>,
) -> ApiResult<Json<ChangeDone>> {
    let loaded = require_change(&state, &current, ip).await?;
    let alias = current_alias(&state, &loaded, id)
        .await
        .map_err(api_error)?;
    if alias.active == input.active {
        return Ok(already());
    }
    if !alias.goto_whole {
        // Its targets are sent again with the change; never a list WeMailIt
        // could not read whole.
        return Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "WeMailIt cannot read this alias's targets whole, so it does not change it. \
             Turn it off or on in Mailcow.",
        ));
    }
    let mut attr = serde_json::Map::new();
    attr.insert("active".into(), u8::from(input.active).into());
    match alias.special {
        Some(s) => {
            attr.insert(s.flag().into(), 1.into());
        }
        None if !alias.goto.is_empty() => {
            attr.insert("goto".into(), alias.goto.join(",").into());
        }
        None => {}
    }
    let body = json!({ "items": [id], "attr": attr });
    let result = mailcow::write(&state, &loaded, Write::EditAlias, &body).await;
    finish(
        &state,
        actor(&current, ip),
        if input.active {
            "mailcow.alias.turned_on"
        } else {
            "mailcow.alias.turned_off"
        },
        alias.address,
        json!({}),
        result,
    )
    .await?;
    Ok(done())
}

// ---------------------------------------------------------------------------
// App passwords
// ---------------------------------------------------------------------------

/// A new app password.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppPasswordInput {
    /// A name, so the person can tell it apart.
    pub name: String,
    /// What it may be used for (at least one).
    pub protocols: Vec<AppProtocol>,
}

/// A new app password, **shown once**.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppPasswordCreated {
    /// The mailbox.
    pub mailbox: String,
    /// The name.
    pub name: String,
    /// What it may be used for.
    pub protocols: Vec<AppProtocol>,
    /// The password. This is the only time it is shown: WeMailIt does not keep,
    /// log or record it.
    pub password: String,
}

/// 16 random characters in four groups (`Q7mR-2vXk-9pLt-Hc4W`), from letters
/// and digits without look-alikes; about 92 bits.
pub(super) fn new_app_password() -> anyhow::Result<Zeroizing<String>> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let bytes = Zeroizing::new(random_bytes::<64>()?);
    let mut out = Zeroizing::new(String::with_capacity(19));
    let mut n = 0;
    // Rejection sampling: no bias.
    let limit = 256 - (256 % ALPHABET.len());
    for b in bytes.iter() {
        if usize::from(*b) >= limit {
            continue;
        }
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]));
        n += 1;
        if n == 16 {
            break;
        }
    }
    anyhow::ensure!(n == 16, "not enough random bytes");
    // Mailcow's default policy wants a digit, a lower and an upper case letter.
    let has = |f: fn(&char) -> bool| out.chars().any(|c| f(&c));
    if has(char::is_ascii_digit) && has(char::is_ascii_lowercase) && has(char::is_ascii_uppercase) {
        Ok(out)
    } else {
        new_app_password()
    }
}

/// Makes an app password for a mailbox (on, for the protocols given). WeMailIt
/// chooses the value and returns it **once** in this answer; it is not stored,
/// logged or recorded.
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/app-passwords",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox address")),
    request_body = AppPasswordInput,
    responses(
        (status = 200, description = "Made; the password is in this answer only", body = AppPasswordCreated),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn create_app_password(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<AppPasswordInput>,
) -> ApiResult<Json<AppPasswordCreated>> {
    let mailbox = mailbox_param(&address)?;
    let name: String = input.name.trim().chars().take(100).collect();
    if name.is_empty() {
        return Err(field("name", "required", "Enter a name."));
    }
    let mut protocols: Vec<AppProtocol> = Vec::new();
    for p in &input.protocols {
        if !protocols.contains(p) {
            protocols.push(*p);
        }
    }
    if protocols.is_empty() {
        return Err(field("protocols", "required", "Tick at least one."));
    }
    let loaded = require_change(&state, &current, ip).await?;
    let password = new_app_password()?;
    let body = json!({
        "username": mailbox,
        "app_name": name,
        "app_passwd": password.as_str(),
        "app_passwd2": password.as_str(),
        "protocols": protocols.iter().map(|p| p.field()).collect::<Vec<_>>(),
        "active": 1,
    });
    let result = mailcow::write(&state, &loaded, Write::AddAppPassword, &body).await;
    drop(body);
    finish(
        &state,
        actor(&current, ip),
        "mailcow.app_password.created",
        mailbox.clone(),
        json!({ "name": name, "protocols": protocols }),
        result,
    )
    .await?;
    Ok(Json(AppPasswordCreated {
        mailbox,
        name,
        protocols,
        password: password.to_string(),
    }))
}

/// Turns an app password off (the app stops at its next sign-in) or on. Sends
/// its name, protocols and mailbox again (an edit without the mailbox moves it
/// in Mailcow).
#[utoipa::path(
    post,
    path = "/admin/mailcow/mailboxes/{address}/app-passwords/{id}/state",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("address" = String, Path, description = "The mailbox address"),
        ("id" = i64, Path, description = "Mailcow's app password id"),
    ),
    request_body = ActiveInput,
    responses(
        (status = 200, description = "Done or already so", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn set_app_password_state(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path((address, id)): Path<(String, i64)>,
    ApiJson(input): ApiJson<ActiveInput>,
) -> ApiResult<Json<ChangeDone>> {
    let mailbox = mailbox_param(&address)?;
    let loaded = require_change(&state, &current, ip).await?;
    let app = app_passwords(&state, &loaded, &mailbox)
        .await?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| not_found("app password"))?;
    if app.active == input.active {
        return Ok(already());
    }
    if !app.name_whole {
        // The edit must send the name again; never one WeMailIt changed.
        return Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "WeMailIt cannot send this app password's name back unchanged, so it does not \
             change it. Turn it off or on in Mailcow.",
        ));
    }
    let body = json!({
        "items": [id],
        "attr": {
            "username": mailbox,
            "app_name": app.name,
            "protocols": app.protocols,
            "active": u8::from(input.active),
        }
    });
    let result = mailcow::write(&state, &loaded, Write::EditAppPassword, &body).await;
    finish(
        &state,
        actor(&current, ip),
        if input.active {
            "mailcow.app_password.turned_on"
        } else {
            "mailcow.app_password.turned_off"
        },
        mailbox,
        json!({ "name": app.name }),
        result,
    )
    .await?;
    Ok(done())
}

// ---------------------------------------------------------------------------
// Quarantine and queue
// ---------------------------------------------------------------------------

/// Releases a quarantined message: Mailcow delivers it as if it had passed the
/// spam check, **learns it as not spam**, and removes it from the quarantine.
#[utoipa::path(
    post,
    path = "/admin/mailcow/quarantine/{id}/release",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("id" = i64, Path, description = "Mailcow's quarantine id")),
    responses(
        (status = 200, description = "Released", body = ChangeDone),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn release_quarantine(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(id): Path<i64>,
) -> ApiResult<Json<ChangeDone>> {
    if id <= 0 {
        return Err(not_found("message"));
    }
    let loaded = require_change(&state, &current, ip).await?;
    let body = json!({ "items": [id], "attr": { "action": "release" } });
    let result = mailcow::write(&state, &loaded, Write::EditQuarantineItem, &body).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.quarantine.released",
        format!("quarantine:{id}"),
        json!({}),
        result,
    )
    .await?;
    Ok(done())
}

/// Which queued mail to retry.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueRetryInput {
    /// One message's queue id; `null` retries the whole queue. Nothing is
    /// deleted either way.
    #[serde(default)]
    pub queue_id: Option<String>,
}

/// Asks Mailcow to try delivering now: one message (`deliver`) or the whole
/// queue (`flush`). Nothing is deleted; mail that still fails stays queued.
#[utoipa::path(
    post,
    path = "/admin/mailcow/queue/retry",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = QueueRetryInput,
    responses(
        (status = 200, description = "Asked", body = ChangeDone),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused`", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable` or `mailcow_outcome_unknown`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn retry_queue(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<QueueRetryInput>,
) -> ApiResult<Json<ChangeDone>> {
    if let Some(q) = &input.queue_id {
        if !client::valid_queue_id(q) {
            return Err(field("queueId", "invalid", "Not a queue id."));
        }
    }
    let loaded = require_change(&state, &current, ip).await?;
    let (body, target) = match &input.queue_id {
        Some(q) => (
            json!({ "items": [q], "attr": { "action": "deliver" } }),
            format!("queue:{q}"),
        ),
        None => (
            json!({ "items": [], "attr": { "action": "flush" } }),
            "queue:all".to_owned(),
        ),
    };
    let result = mailcow::write(&state, &loaded, Write::EditMailQueue, &body).await;
    finish(
        &state,
        actor(&current, ip),
        "mailcow.queue.retried",
        target,
        json!({}),
        result,
    )
    .await?;
    Ok(done())
}

// ---------------------------------------------------------------------------
// The public Reset Password page
// ---------------------------------------------------------------------------

/// A Reset Password link's token (from the page address after `#`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkTokenInput {
    /// The token.
    #[schema(value_type = String, write_only)]
    pub token: SecretString,
}

/// What a live link is for.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkInfo {
    /// The mailbox.
    pub mailbox: String,
    /// When the link ends.
    pub expires_at: i64,
}

fn link_hash(token: &SecretString) -> Option<[u8; 32]> {
    let t = token.expose();
    (t.len() == 43
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| hash_token(t))
}

fn link_gone() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "This link does not work any more. It may have been used or be older than 24 hours. \
         Ask your administrator for a new one.",
    )
}

fn link_throttle(state: &AppState, ip: std::net::IpAddr) -> ApiResult<()> {
    let now = state.clock().now();
    state
        .mailcow()
        .link_attempt(ip, now)
        .map_err(AppError::rate_limited)
}

/// Checks a Reset Password link (public; throttled per client address).
#[utoipa::path(
    post,
    path = "/mailbox-password/check",
    tag = "admin",
    request_body = LinkTokenInput,
    responses(
        (status = 200, description = "The link works", body = LinkInfo),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: used, expired or unknown", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn check_link(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<LinkTokenInput>,
) -> ApiResult<Json<LinkInfo>> {
    link_throttle(&state, ip)?;
    let hash = link_hash(&input.token).ok_or_else(link_gone)?;
    let now = state.clock().now();
    let link = state
        .db()
        .call(move |c| mstore::live_link(c, &hash, now))
        .await?
        .ok_or_else(link_gone)?;
    Ok(Json(LinkInfo {
        mailbox: link.mailbox,
        expires_at: link.expires_at,
    }))
}

/// A new mailbox password.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetPasswordInput {
    /// The link's token.
    #[schema(value_type = String, write_only)]
    pub token: SecretString,
    /// The new password. Sent to Mailcow; never stored, logged or shown.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

/// What the public password page may say when Mailcow cannot take the
/// password: words for the mailbox's owner only, never how the server or its
/// Mailcow connection is set up. Mailcow's password rules (`mailcow_refused`)
/// are passed on, so the person can choose another.
fn public_error(e: MailcowError) -> AppError {
    match e {
        MailcowError::Refused(_) => api_error(e),
        MailcowError::OutcomeUnknown => AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::MailcowOutcomeUnknown,
            "The mail server did not answer, so it is not known whether your new password \
             was set. Try signing in with it. If that does not work, ask your administrator \
             for a new link.",
        ),
        MailcowError::Database(e) => AppError::Internal(e),
        _ => AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::MailServerUnavailable,
            "The mail server cannot take a new password right now. Ask your administrator.",
        ),
    }
}

/// Records a link's use (or a failed try) in the audit log.
fn audit_password_set(
    c: &wemailit_sql::Conn,
    ip: &str,
    mailbox: &str,
    unblocked: bool,
    outcome: Result<(), (&'static str, String)>,
    now: i64,
) -> anyhow::Result<()> {
    let mut details = json!({ "target": mailbox, "unblocked": unblocked });
    match outcome {
        Ok(()) => details["result"] = "done".into(),
        Err((r, reason)) => {
            details["result"] = r.into();
            details["reason"] = reason.into();
        }
    }
    store::audit(
        c,
        &store::NewAudit {
            actor_user_id: None,
            actor: store::ANONYMOUS_ACTOR,
            action: "mailcow.mailbox.password_set",
            client_ip: Some(ip),
            details,
        },
        now,
    )
}

/// Sets a mailbox's password with a Reset Password link (public; throttled per
/// client address; the link works once).
///
/// The link is claimed ("in use") in a write transaction before Mailcow is
/// contacted, so two requests at once set a password only once; the other gets
/// `404`. If nothing was changed in Mailcow (its password rules refused it, or
/// it could not be reached), the claim is given back and the link works again.
/// If Mailcow's answer was lost, the link is spent: the password may be set,
/// and a link that may have done its work does not stay open.
///
/// A link that was withdrawn (Withdraw Link, Block Sign-In, Turn Off, a newer
/// link) does not work, nor does one for a mailbox that is turned off. Setting
/// the password allows sign-in again only if this link blocked it; a block an
/// administrator set later withdrew the link. Errors use words for the
/// mailbox's owner, never the server's setup.
#[utoipa::path(
    post,
    path = "/mailbox-password/set",
    tag = "admin",
    request_body = SetPasswordInput,
    responses(
        (status = 204, description = "The password is set"),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: used, in use, withdrawn, expired or unknown, or the mailbox is turned off", body = ApiError),
        (status = 422, description = "`validation_failed` or `mailcow_refused` (the link still works)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mailcow_outcome_unknown`: the link is spent", body = ApiError),
        (status = 503, description = "`mail_server_unavailable`: the mail server cannot take a password now (the link still works)", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // claim, read, write, then record and settle the link
pub async fn set_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<SetPasswordInput>,
) -> ApiResult<StatusCode> {
    link_throttle(&state, ip)?;
    let hash = link_hash(&input.token).ok_or_else(link_gone)?;
    let now = state.clock().now();
    let peek = state
        .db()
        .call(move |c| mstore::live_link(c, &hash, now))
        .await?
        .ok_or_else(link_gone)?;
    if let Err(v) = crate::password::check_policy(input.password.expose(), &peek.mailbox) {
        return Err(field("password", "policy", &v.message()));
    }
    // In order with Block Sign-In, Turn Off and Withdraw Link for this mailbox.
    let _lock = state.mailcow().lock_mailbox(&peek.mailbox).await;
    let now = state.clock().now();
    let (link, link_block) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let link = mstore::claim_link(&tx, &hash, now)?;
            let block = match &link {
                Some(l) => mstore::link_block(&tx, &l.mailbox)?.is_some(),
                None => false,
            };
            tx.commit()?;
            Ok(link.map(|l| (l, block)))
        })
        .await?
        .ok_or_else(link_gone)?;
    let release = |state: &AppState| {
        let st = state.clone();
        async move { st.db().call(move |c| mstore::release_link(c, &hash)).await }
    };
    let ip_s = ip.to_string();
    let loaded = match mailcow::load(&state, false).await {
        Ok(l) => l,
        Err(e) => {
            release(&state).await?;
            return Err(public_error(e));
        }
    };
    let m = match current_mailbox(&state, &loaded, &link.mailbox).await {
        Ok(m) => m,
        Err(e) => {
            release(&state).await?;
            return Err(public_error(e));
        }
    };
    if m.state == MailboxState::TurnedOff {
        // Turned off (perhaps in Mailcow itself): the link stops working.
        let mailbox = link.mailbox.clone();
        state
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                mstore::withdraw_links(&tx, &mailbox, mstore::Withdrawal::TurnedOff, now)?;
                mstore::release_link(&tx, &hash)?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        return Err(link_gone());
    }
    let mut attr = serde_json::Map::new();
    attr.insert("password".into(), input.password.expose().into());
    attr.insert("password2".into(), input.password.expose().into());
    attr.insert("force_pw_update".into(), 0.into());
    // Only a block WeMailIt set for a link is lifted: an administrator's
    // Block Sign-In (here or from People) forgot the link block.
    let unblocks = link.blocked_sign_in && link_block && m.state == MailboxState::SignInBlocked;
    if unblocks {
        attr.insert("active".into(), MailboxState::Allowed.active().into());
    }
    let body = json!({ "items": [link.mailbox], "attr": attr });
    drop(attr);
    let result = mailcow::write(&state, &loaded, Write::EditMailbox, &body).await;
    drop(body);
    let outcome = result.as_ref().copied().map_err(MailcowError::audit);
    // Spent when the password is or may be set; given back when nothing changed.
    let spend = matches!(result, Ok(()) | Err(MailcowError::OutcomeUnknown));
    let mailbox = link.mailbox.clone();
    let withdrawn_meanwhile = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let withdrawn = if spend {
                if unblocks && outcome.is_ok() {
                    // Sign-in is allowed again: the block is over. (After an
                    // unknown outcome it is kept: a new link still lifts it,
                    // and an allowed mailbox drops it at the next link.)
                    mstore::clear_link_block(&tx, &mailbox)?;
                }
                mstore::use_link(&tx, &hash, now)?
            } else {
                mstore::release_link(&tx, &hash)?;
                false
            };
            audit_password_set(
                &tx,
                &ip_s,
                &mailbox,
                unblocks && outcome.is_ok(),
                outcome,
                now,
            )?;
            tx.commit()?;
            Ok(withdrawn)
        })
        .await?;
    if withdrawn_meanwhile && unblocks && spend {
        // Another WeMailIt server withdrew the link (a block or turn-off) while
        // this request was setting the password: put the block back.
        let again = mailcow::write(
            &state,
            &loaded,
            Write::EditMailbox,
            &client::mailbox_active(&link.mailbox, MailboxState::SignInBlocked.active()),
        )
        .await;
        if let Err(e) = again {
            tracing::warn!(
                result = e.audit().0,
                "a mailbox's block could not be put back after its link was withdrawn"
            );
        }
    }
    result.map_err(public_error)?;
    Ok(StatusCode::NO_CONTENT)
}
