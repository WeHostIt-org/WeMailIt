//! Reset WeMailIt Password (design/mockups/admin-password-reset.html, D1 to D21):
//! an administrator makes a one-time link with which another person chooses a
//! new WeMailIt password.
//!
//! # Routes and their checks
//!
//! - `GET /admin/people/{userId}/password-link` (administrators; also the
//!   recovery sign-in): what the panel and the dialog show. From the recovery
//!   sign-in the names of linked desktop apps are left out (`null`), only their
//!   number is given, as for keys.
//! - `POST /admin/people/{userId}/password-link` (administrators; also the
//!   recovery sign-in, then marked `fromRecoverySignIn` in the audit log): needs
//!   a fresh Confirm It Is You (5 minutes). In one write transaction: the actor
//!   is still an administrator who can sign in; the person exists; is not the
//!   actor (D10); has a WeMailIt password (D9); is not blocked (D9); from a
//!   recovery session, is not an administrator (security review H1); the actor
//!   made fewer than [`ADMIN_LINKS_PER_HOUR`] links in the last hour and the
//!   person got fewer than [`PERSON_LINKS_PER_DAY`] in the last day (D15). Then
//!   the open link is withdrawn (`new_link`), with Stop The Current Password Now
//!   the password is stopped and every session, pending sign-in and trusted
//!   browser of the person ends (D4, D5), the new link's SHA-256 is stored and
//!   the token is returned **once** (D2, D20). Linked desktop apps, two-step
//!   verification, keys and the Mailcow mailbox password are not touched (D6
//!   to D8).
//! - `POST /admin/people/{userId}/password-link/withdraw` (administrators;
//!   no proof in a normal session: it only takes access away, D13). From the
//!   recovery sign-in: a fresh proof, and never for an administrator or
//!   yourself (security review M1).
//! - `POST /set-password/check` and `POST /set-password/set` (public; the link
//!   is the only credential): the sign-in limits per client address; a link
//!   that does not work is counted as a failed sign-in for the address and
//!   recorded as `account.password_link_refused` (anonymous, repeats merged).
//!   Every reason a link does not work gets the same `404`. Setting the
//!   password takes a slot in the signed-in hashing lane, then in one write
//!   transaction marks the link used, sets the password (clearing a stop),
//!   ends every session and pending sign-in and forgets trusted browsers. It
//!   does not sign in (D3).
//! - `GET /account/password-link-notice` and
//!   `POST /account/password-link-notice/dismiss` (signed in): the one-time
//!   notice at the person's next sign-in (D17).
//!
//! The link is withdrawn by Withdraw Link, a newer link, Block Person
//! ([`withdraw_for_block`]) and the person's own password change
//! ([`withdraw_for_own_change`], D12). A link-set password never goes through
//! the own-change route, so the two are told apart by the route that ran.
//!
//! Never logged, stored or audited: the token and the password.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use wemailit_sql::Conn;

use super::admin::RESET_REASON_MAX;
use super::auth::{label_of, CurrentSession};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use crate::crypto::{hash_token, Token};
use crate::password::Lane;
use crate::settings::{Errors, SecretString};
use crate::store::password_links::{self as pl, Withdrawal};
use crate::store::people as pp;
use crate::store::{self, NewAudit, Role, User};
use crate::throttle::{RetryAfter, Scope};
use crate::AppState;

/// Links one administrator may make in an hour (D15).
pub const ADMIN_LINKS_PER_HOUR: i64 = 10;

/// Links made for one person in a day (D15). The server command does not count.
pub const PERSON_LINKS_PER_DAY: i64 = 3;

/// The actor of the server command.
pub const SERVER_COMMAND: &str = "server command";

/// Recorded for a blank reason (D19).
pub const NO_REASON: &str = "No reason given";

/// The `target` of `account.password_link_refused` (no person is known).
const REFUSED_TARGET: &str = "password link";

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

/// Why no link can be made for this person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PasswordLinkRefusal {
    /// It is you: change your own password in Account Security (D10).
    Yourself,
    /// They sign in with their mailbox password or single sign-on only (D9).
    NoPassword,
    /// They are blocked: Unblock first (D9).
    Blocked,
    /// They are an administrator and this is a recovery session (security
    /// review H1): sign in normally, or use the server command.
    AdministratorFromRecovery,
    /// You are an administrator through a single sign-on provider's group, and
    /// they are one who is not.
    AdministratorOutOfReach,
}

/// The person's open link.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenPasswordLink {
    /// When it was made.
    pub created_at: i64,
    /// When it stops working (24 hours after).
    pub expires_at: i64,
    /// Who made it: the administrator's name, or "server command".
    pub made_by: String,
    /// Making it stopped the current password.
    pub stopped_password: bool,
}

/// What the panel and the Reset WeMailIt Password dialog show.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // independent facts the dialog shows
pub struct PasswordLinkStatus {
    /// The person's id.
    pub id: String,
    /// Their name.
    pub name: String,
    /// Their address.
    pub email: String,
    /// They are an administrator.
    pub administrator: bool,
    /// Two-step verification is on for them (the dialog then offers Reset
    /// Two-Step Verification first).
    pub two_step_on: bool,
    /// Why no link can be made, or `null` when one can.
    pub refused: Option<PasswordLinkRefusal>,
    /// Their open link.
    pub open_link: Option<OpenPasswordLink>,
    /// When their current password was stopped by a link, while it is.
    pub password_stopped_at: Option<i64>,
    /// How many desktop apps they have linked (they stay linked, D6).
    pub linked_desktop_apps: usize,
    /// Their names; `null` from the recovery sign-in, which reads only the number.
    pub linked_desktop_app_names: Option<Vec<String>>,
    /// Their passkeys and security keys (unchanged, D7).
    pub passkeys: i64,
    /// Mailcow control is set up (the dialog then offers Open Mailcow Mailboxes).
    pub mailcow_connected: bool,
    /// The request came from the recovery sign-in.
    pub recovery: bool,
}

fn not_found() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "No such person.",
    )
}

fn conflict(message: impl Into<String>) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

fn no_longer_administrator() -> AppError {
    AppError::new(
        StatusCode::FORBIDDEN,
        ErrorCode::Forbidden,
        "Only administrators can do this.",
    )
}

fn first_name(user: &User) -> &str {
    user.name.split_whitespace().next().unwrap_or(&user.name)
}

/// Why no link can be made for `target` by `actor_id` (`None`: the server
/// command, which may make one for anyone with a password).
fn refusal(
    conn: &Conn,
    actor_id: Option<i64>,
    target: &User,
) -> anyhow::Result<Option<PasswordLinkRefusal>> {
    if Some(target.id) == actor_id {
        return Ok(Some(PasswordLinkRefusal::Yourself));
    }
    if target.provisional || !pl::password_state(conn, target.id)?.has_password {
        return Ok(Some(PasswordLinkRefusal::NoPassword));
    }
    if target.disabled {
        return Ok(Some(PasswordLinkRefusal::Blocked));
    }
    Ok(None)
}

fn refusal_error(why: PasswordLinkRefusal, target: &User) -> AppError {
    match why {
        PasswordLinkRefusal::Yourself => conflict(
            "You cannot make a password link for yourself. Change your own password in \
             Account Security.",
        ),
        PasswordLinkRefusal::NoPassword => conflict(format!(
            "{} has no WeMailIt password: they sign in with their mailbox password or single \
             sign-on. Nothing was made.",
            target.name
        )),
        PasswordLinkRefusal::Blocked => conflict(format!(
            "{} is blocked, so no link was made. Unblock {} first.",
            target.name,
            first_name(target)
        )),
        PasswordLinkRefusal::AdministratorFromRecovery => {
            conflict(administrator_from_recovery(target))
        }
        PasswordLinkRefusal::AdministratorOutOfReach => super::admin::group_administrator_refused(),
    }
}

/// Security review H1: from a recovery session, never for an administrator.
fn administrator_from_recovery(target: &User) -> String {
    format!(
        "{} is an administrator. Not from the recovery sign-in: sign in normally, or use \
         the server command make-password-link. Nothing changed.",
        target.name
    )
}

/// [`refusal`], then (security review H1) a recovery session is refused an
/// administrator target.
fn refusal_for_session(
    conn: &Conn,
    actor_id: i64,
    from_recovery: bool,
    target: &User,
) -> anyhow::Result<Option<PasswordLinkRefusal>> {
    if let Some(why) = refusal(conn, Some(actor_id), target)? {
        return Ok(Some(why));
    }
    if from_recovery && target.role == Role::Administrator {
        return Ok(Some(PasswordLinkRefusal::AdministratorFromRecovery));
    }
    if store::out_of_group_reach(conn, actor_id, target)? {
        return Ok(Some(PasswordLinkRefusal::AdministratorOutOfReach));
    }
    Ok(None)
}

/// What the panel and the dialog show about one person's WeMailIt password.
#[utoipa::path(
    get,
    path = "/admin/people/{userId}/password-link",
    tag = "admin",
    security(("session" = [])),
    params(("userId" = String, Path, description = "Person id")),
    responses(
        (status = 200, description = "The person's password link state", body = PasswordLinkStatus),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator)", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
    )
)]
pub async fn status(
    State(state): State<AppState>,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<PasswordLinkStatus>> {
    let recovery = current.session.kind == store::SessionKind::Recovery;
    let now = state.clock().now();
    let you = current.session.user.id;
    let view = state
        .db()
        .call(move |c| {
            let Some(target) = store::user_by_public_id(c, &user_id)? else {
                return Ok(None);
            };
            let refused = refusal_for_session(c, you, recovery, &target)?;
            let password = pl::password_state(c, target.id)?;
            let open = pl::open_link(c, target.id, now)?;
            let apps = pl::linked_app_names(c, target.id)?;
            let passkeys = store::passkeys::count(c, target.id)?;
            let mailcow_connected = crate::mailcow::store::control(c)?.is_some();
            Ok(Some(PasswordLinkStatus {
                id: target.public_id,
                name: target.name,
                email: target.email,
                administrator: target.role == Role::Administrator,
                two_step_on: target.two_step_enabled,
                refused,
                open_link: open.map(|o| OpenPasswordLink {
                    created_at: o.created_at,
                    expires_at: o.expires_at,
                    made_by: o.made_by,
                    stopped_password: o.stopped_password,
                }),
                password_stopped_at: password.stopped_at,
                linked_desktop_apps: apps.len(),
                // Point (b) of the mockup: the recovery sign-in reads the
                // number of linked apps, never their names.
                linked_desktop_app_names: (!recovery).then_some(apps),
                passkeys,
                mailcow_connected,
                recovery,
            }))
        })
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(view))
}

// ---------------------------------------------------------------------------
// Make
// ---------------------------------------------------------------------------

const fn yes() -> bool {
    true
}

/// Make a password link.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MakePasswordLinkRequest {
    /// Stop The Current Password Now (on by default, D4): the current password
    /// stops working and every session ends now, not only when the new one is set.
    #[serde(default = "yes")]
    pub stop_current_password: bool,
    /// Optional reason for the audit log, at most 200 characters on one line.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A password link was made.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLinkMade {
    /// The link's token, **shown once**: the person opens
    /// `/set-password#<token>`. Only its SHA-256 is kept.
    pub link_token: String,
    /// When it stops working (24 hours).
    pub expires_at: i64,
    /// The current password was stopped and the person signed out.
    pub password_stopped: bool,
    /// The server's configured public address (`WEMAILIT_PUBLIC_URL`) to build
    /// the link on; `null` when none is configured.
    pub link_base: Option<String>,
}

/// Who makes a link.
struct Maker<'a> {
    /// The administrator, or `None` for the server command.
    user: Option<&'a User>,
    client_ip: Option<&'a str>,
    from_recovery: bool,
}

impl Maker<'_> {
    fn name(&self) -> &str {
        self.user.map_or(SERVER_COMMAND, |u| u.email.as_str())
    }

    fn audit(
        &self,
        conn: &Conn,
        action: &str,
        details: serde_json::Value,
        now: i64,
    ) -> anyhow::Result<()> {
        store::audit(
            conn,
            &NewAudit {
                actor_user_id: self.user.map(|u| u.id),
                actor: self.name(),
                action,
                client_ip: self.client_ip,
                details,
            },
            now,
        )
    }
}

/// What making a link did.
struct Made {
    token: Token,
    expires_at: i64,
}

/// Makes the link in the caller's write transaction, after the checks.
fn make_in_tx(
    tx: &Conn,
    maker: &Maker<'_>,
    target: &User,
    stop: bool,
    reason: Option<&str>,
    now: i64,
) -> anyhow::Result<Made> {
    if pl::withdraw(tx, target.id, maker.name(), Withdrawal::NewLink, now)? {
        maker.audit(
            tx,
            "account.password_link_withdrawn",
            json!({
                "target": target.email,
                "targetId": target.public_id,
                "why": Withdrawal::NewLink.as_str(),
                "fromRecoverySignIn": maker.from_recovery,
            }),
            now,
        )?;
    }
    let mut sessions_ended = 0;
    if stop {
        pl::stop_password(tx, target.id, maker.name(), now)?;
        sessions_ended = pl::session_count(tx, target.id)?;
        store::delete_user_sessions(tx, target.id)?;
        store::delete_user_trusted_browsers(tx, target.id)?;
    }
    let token = Token::generate()?;
    let expires_at = pl::insert(
        tx,
        &pl::NewLink {
            token_hash: &token.hash,
            user_id: target.id,
            created_by: maker.name(),
            created_by_user_id: maker.user.map(|u| u.id),
            stopped_password: stop,
            from_recovery: maker.from_recovery,
        },
        now,
    )?;
    maker.audit(
        tx,
        "account.password_link_made",
        json!({
            "target": target.email,
            "targetId": target.public_id,
            "reason": reason.unwrap_or(NO_REASON),
            "stopNow": stop,
            "sessionsEnded": sessions_ended,
            "trustedBrowsersForgotten": stop,
            "expiresAt": expires_at,
            "fromRecoverySignIn": maker.from_recovery,
        }),
        now,
    )?;
    Ok(Made { token, expires_at })
}

fn limit_reached(message: String, oldest: Option<i64>, window: i64, now: i64) -> AppError {
    let wait = oldest.map_or(window, |o| o + window - now).max(1);
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::RateLimited,
            message,
            fields: None,
            retry_after_seconds: Some(wait),
        },
    }
}

/// A checked reason: trimmed, `None` when blank.
fn checked_reason(reason: Option<String>) -> ApiResult<Option<String>> {
    let reason = reason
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
    Ok(reason)
}

/// Make a one-time link with which another person chooses a new WeMailIt
/// password (Reset WeMailIt Password).
///
/// Needs a fresh "Confirm It Is You". Not for yourself, people without a
/// WeMailIt password or blocked people (`409`). At most 10 links per
/// administrator per hour and 3 per person per day (`429` with
/// `retryAfterSeconds`). Makes the person's open link stop. With
/// `stopCurrentPassword` (the default) their current password stops working
/// now, and every session and pending sign-in ends and trusted browsers are
/// forgotten. Linked desktop apps, two-step verification, keys and the Mailcow
/// mailbox password are not changed. Works from the recovery sign-in too (the
/// audit entry then has `fromRecoverySignIn: true`). The token is returned
/// once and never stored, logged or recorded.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/password-link",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id")),
    request_body = MakePasswordLinkRequest,
    responses(
        (status = 200, description = "Made; the token is shown once", body = PasswordLinkMade),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: yourself, no WeMailIt password, blocked, or an administrator from the recovery sign-in", body = ApiError),
        (status = 422, description = "`validation_failed`: `reason`", body = ApiError),
        (status = 429, description = "`rate_limited`: 10 links per administrator per hour or 3 per person per day", body = ApiError),
    )
)]
pub async fn make(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
    ApiJson(body): ApiJson<MakePasswordLinkRequest>,
) -> ApiResult<Json<PasswordLinkMade>> {
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let reason = checked_reason(body.reason)?;
    let stop = body.stop_current_password;
    let ip = ip.to_string();
    let (made, target) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(actor) = pp::usable_person(&tx, current.session.user.id)?
                .filter(pp::is_active_administrator)
            else {
                return Ok(Err(no_longer_administrator()));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found()));
            };
            if let Some(why) = refusal_for_session(&tx, actor.id, from_recovery, &target)? {
                return Ok(Err(refusal_error(why, &target)));
            }
            let (by_actor, oldest) = pl::made_by_since(&tx, actor.id, now - 3600)?;
            if by_actor >= ADMIN_LINKS_PER_HOUR {
                return Ok(Err(limit_reached(
                    format!(
                        "You have made {ADMIN_LINKS_PER_HOUR} password links in the last hour. \
                         Nothing was made."
                    ),
                    oldest,
                    3600,
                    now,
                )));
            }
            let (for_target, oldest) = pl::made_for_since(&tx, target.id, now - 86_400)?;
            if for_target >= PERSON_LINKS_PER_DAY {
                return Ok(Err(limit_reached(
                    format!(
                        "{PERSON_LINKS_PER_DAY} password links were made for {} in the last day. \
                         Nothing was made.",
                        target.name
                    ),
                    oldest,
                    86_400,
                    now,
                )));
            }
            let maker = Maker {
                user: Some(&actor),
                client_ip: Some(&ip),
                from_recovery,
            };
            let made = make_in_tx(&tx, &maker, &target, stop, reason.as_deref(), now)?;
            tx.commit()?;
            Ok(Ok((made, target)))
        })
        .await??;
    if stop {
        // Their pending sign-ins ended: so do the mailboxes waiting for them.
        state.deferred_mailboxes().forget_user(target.id, None);
    }
    // A password link holds their scheduled messages for a check (Send
    // Later M5).
    crate::later::hold_for_check(&state, target.id).await;
    Ok(Json(PasswordLinkMade {
        link_token: made.token.value.to_string(),
        expires_at: made.expires_at,
        password_stopped: stop,
        link_base: state.public_origin().map(str::to_owned),
    }))
}

// ---------------------------------------------------------------------------
// Withdraw
// ---------------------------------------------------------------------------

/// Withdraw the person's open password link (no confirmation in a normal
/// session: it only takes access away). From the recovery sign-in it needs a
/// fresh "Confirm It Is You" and is refused for an administrator or yourself
/// (`409`). A password it stopped stays stopped; a new link sets one.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/password-link/withdraw",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id")),
    responses(
        (status = 204, description = "Withdrawn"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required` (recovery sign-in)", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: no open link; from the recovery sign-in also an administrator or yourself", body = ApiError),
    )
)]
pub async fn withdraw(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<StatusCode> {
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    let now = state.clock().now();
    // Security review M1: from a recovery session, Withdraw is a change to
    // another person like making a link: a fresh proof, and never for an
    // administrator (nor yourself). A normal session needs no proof (D13).
    if from_recovery {
        super::account::require_proof(&current, now)?;
    }
    let ip = ip.to_string();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(actor) = pp::usable_person(&tx, current.session.user.id)?
                .filter(pp::is_active_administrator)
            else {
                return Ok(Err(no_longer_administrator()));
            };
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found()));
            };
            if from_recovery && target.id == actor.id {
                return Ok(Err(conflict(
                    "Not from the recovery sign-in for your own account. Nothing changed.",
                )));
            }
            if from_recovery && target.role == Role::Administrator {
                return Ok(Err(conflict(administrator_from_recovery(&target))));
            }
            if store::out_of_group_reach(&tx, actor.id, &target)? {
                return Ok(Err(super::admin::group_administrator_refused()));
            }
            if !pl::withdraw(&tx, target.id, &actor.email, Withdrawal::Withdrawn, now)? {
                return Ok(Err(conflict(format!(
                    "There is no open password link for {}.",
                    target.name
                ))));
            }
            let maker = Maker {
                user: Some(&actor),
                client_ip: Some(&ip),
                from_recovery,
            };
            maker.audit(
                &tx,
                "account.password_link_withdrawn",
                json!({
                    "target": target.email,
                    "targetId": target.public_id,
                    "why": Withdrawal::Withdrawn.as_str(),
                    "fromRecoverySignIn": from_recovery,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Block Person (WeMailIt sign-in) withdraws the person's open link, in the
/// caller's transaction, and records it when there was one (D9).
///
/// # Errors
///
/// Database errors.
pub(super) fn withdraw_for_block(
    tx: &Conn,
    current: &CurrentSession,
    ip: &str,
    target: &User,
    now: i64,
) -> anyhow::Result<()> {
    let actor = &current.session.user;
    let from_recovery = current.session.kind == store::SessionKind::Recovery;
    if pl::withdraw(tx, target.id, &actor.email, Withdrawal::Blocked, now)? {
        Maker {
            user: Some(actor),
            client_ip: Some(ip),
            from_recovery,
        }
        .audit(
            tx,
            "account.password_link_withdrawn",
            json!({
                "target": target.email,
                "targetId": target.public_id,
                "why": Withdrawal::Blocked.as_str(),
                "fromRecoverySignIn": from_recovery,
            }),
            now,
        )?;
    }
    Ok(())
}

/// The person changed their own password (`POST /auth/password`): their open
/// link stops, in the caller's transaction, recorded when there was one (D12).
///
/// # Errors
///
/// Database errors.
pub(super) fn withdraw_for_own_change(
    tx: &Conn,
    user: &User,
    ip: &str,
    now: i64,
) -> anyhow::Result<()> {
    if pl::withdraw(tx, user.id, &user.email, Withdrawal::PasswordChanged, now)? {
        Maker {
            user: Some(user),
            client_ip: Some(ip),
            from_recovery: false,
        }
        .audit(
            tx,
            "account.password_link_withdrawn",
            json!({
                "target": user.email,
                "targetId": user.public_id,
                "why": Withdrawal::PasswordChanged.as_str(),
            }),
            now,
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The person's page
// ---------------------------------------------------------------------------

/// A password link's token (from the page address after `#`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasswordLinkToken {
    /// The token.
    #[schema(value_type = String, write_only)]
    pub token: SecretString,
}

/// What a working link is for.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLinkInfo {
    /// The person's WeMailIt address.
    pub email: String,
    /// When the link stops working.
    pub expires_at: i64,
}

fn token_hash(token: &SecretString) -> Option<[u8; 32]> {
    let t = token.expose();
    (t.len() == 43
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| hash_token(t))
}

/// The same answer for every link that does not work: used, expired,
/// withdrawn, unknown, cut off, or its person blocked (D12).
fn link_gone() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "This link cannot be used. Ask your administrator for a new one.",
    )
}

/// The sign-in limits per client address (D15): refused while the address
/// has too many failed sign-ins; every request counts as an attempt.
fn page_throttle(state: &AppState, ip: std::net::IpAddr) -> ApiResult<()> {
    let now = state.clock().now();
    let throttle = state.throttle();
    let p = &throttle.policies;
    throttle
        .check_ip(Scope::LoginIpFailures, ip, p.login_ip_failures, now)
        .and_then(|()| throttle.hit_ip(Scope::LoginIpAttempts, ip, p.login_ip_attempts, now))
        .map_err(|RetryAfter(s)| AppError::rate_limited(s))
}

/// A link that does not work: counted as a failed sign-in for the address and
/// recorded (anonymous, repeats merged; never the token).
async fn refused(
    state: &AppState,
    ip: std::net::IpAddr,
    step: &'static str,
) -> ApiResult<AppError> {
    let now = state.clock().now();
    let throttle = state.throttle();
    throttle.count_ip(
        Scope::LoginIpFailures,
        ip,
        throttle.policies.login_ip_failures,
        now,
    );
    let ip = ip.to_string();
    state
        .db()
        .call(move |c| {
            store::audit_coalesced(
                c,
                &NewAudit {
                    actor_user_id: None,
                    actor: store::ANONYMOUS_ACTOR,
                    action: "account.password_link_refused",
                    client_ip: Some(&ip),
                    details: json!({ "target": REFUSED_TARGET, "step": step }),
                },
                REFUSED_TARGET,
                now,
            )
        })
        .await?;
    Ok(link_gone())
}

/// Checks a WeMailIt password link (public; the sign-in limits per client
/// address). Every link that does not work gets the same `404`.
#[utoipa::path(
    post,
    path = "/set-password/check",
    tag = "auth",
    request_body = PasswordLinkToken,
    responses(
        (status = 200, description = "The link works", body = PasswordLinkInfo),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: the link cannot be used", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn check(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<PasswordLinkToken>,
) -> ApiResult<Json<PasswordLinkInfo>> {
    page_throttle(&state, ip)?;
    let Some(hash) = token_hash(&input.token) else {
        return Err(refused(&state, ip, "check").await?);
    };
    let now = state.clock().now();
    let Some(link) = state
        .db()
        .call(move |c| pl::live_link(c, &hash, now))
        .await?
    else {
        return Err(refused(&state, ip, "check").await?);
    };
    Ok(Json(PasswordLinkInfo {
        email: link.email,
        expires_at: link.expires_at,
    }))
}

/// A new WeMailIt password, set with a link.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetPasswordWithLink {
    /// The link's token.
    #[schema(value_type = String, write_only)]
    pub token: SecretString,
    /// The new password: at least 12 characters, at most 256, not the email
    /// address. Never stored in the clear, logged or shown.
    #[schema(value_type = String, format = Password, write_only)]
    pub password: SecretString,
}

/// Sets the person's WeMailIt password with a link (public; the sign-in limits
/// per client address; the link works once).
///
/// Does not sign in: every session and pending sign-in of the person ends and
/// their trusted browsers are forgotten; they sign in with the new password
/// (and their second step). A password a link stopped works again only as the
/// new one. The Mailcow mailbox password does not change.
#[utoipa::path(
    post,
    path = "/set-password/set",
    tag = "auth",
    request_body = SetPasswordWithLink,
    responses(
        (status = 204, description = "The password is set; nobody is signed in"),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: the link cannot be used", body = ApiError),
        (status = 422, description = "`validation_failed`: `password` breaks the policy (the link still works)", body = ApiError),
        (status = 429, description = "`rate_limited` (also when the server is busy checking passwords)", body = ApiError),
    )
)]
pub async fn set(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(input): ApiJson<SetPasswordWithLink>,
) -> ApiResult<StatusCode> {
    page_throttle(&state, ip)?;
    let Some(hash) = token_hash(&input.token) else {
        return Err(refused(&state, ip, "set").await?);
    };
    let now = state.clock().now();
    let Some(peek) = state
        .db()
        .call(move |c| pl::live_link(c, &hash, now))
        .await?
    else {
        return Err(refused(&state, ip, "set").await?);
    };
    if let Err(v) = crate::password::check_policy(input.password.expose(), &peek.email) {
        let mut e = Errors::default();
        e.add("password", "policy", v.message());
        return Err(AppError::validation(e.into_vec()));
    }
    let phc = state
        .hasher()
        .hash(input.password.to_zeroizing(), Lane::Authenticated)
        .await?;
    drop(input);
    let now = state.clock().now();
    let ip_text = ip.to_string();
    let label = label_of(&headers);
    let used = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // In one statement: two requests at once set a password only once.
            let Some(used) = pl::use_link(&tx, &hash, &ip_text, &label, now)? else {
                return Ok(None);
            };
            store::set_password(&tx, used.user_id, &phc, now)?;
            let sessions_ended = pl::session_count(&tx, used.user_id)?;
            store::delete_user_sessions(&tx, used.user_id)?;
            let forgotten = store::delete_user_trusted_browsers(&tx, used.user_id)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(used.user_id),
                    actor: &used.email,
                    action: "account.password_set_by_link",
                    client_ip: Some(&ip_text),
                    details: json!({
                        "target": used.email,
                        "linkMadeBy": used.created_by,
                        "clientIp": ip_text,
                        "sessionsEnded": sessions_ended,
                        "trustedBrowsersForgotten": forgotten,
                    }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(Some(used.user_id))
        })
        .await?;
    let Some(user_id) = used else {
        // Used, withdrawn or expired while the password was hashed.
        return Err(link_gone());
    };
    // Their pending sign-ins ended: so do the mailboxes waiting for them.
    state.deferred_mailboxes().forget_user(user_id, None);
    // The new password holds their scheduled messages for a check (M5).
    crate::later::hold_for_check(&state, user_id).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// The one-time notice
// ---------------------------------------------------------------------------

/// The notice at the next sign-in after a password was set with a link (D17).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLinkNotice {
    /// Who made the link: the administrator's name, or "server command".
    pub made_by: String,
    /// When the link was made.
    pub made_at: i64,
    /// When the password was set with it.
    pub set_at: i64,
    /// The browser it was set from (for example "Firefox on Windows").
    pub from_label: Option<String>,
    /// The client address it was set from.
    pub from_ip: Option<String>,
    /// The person's passkeys and security keys (then the notice offers to
    /// review them).
    pub passkeys: i64,
}

/// The signed-in person's pending notice.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLinkNoticeResponse {
    /// The notice, or `null` when there is none to show.
    pub notice: Option<PasswordLinkNotice>,
}

/// The one-time notice after a password was set with a link: who made the
/// link, when it was used and from where. Shown until dismissed.
#[utoipa::path(
    get,
    path = "/account/password-link-notice",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "The notice, if any", body = PasswordLinkNoticeResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn notice(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<PasswordLinkNoticeResponse>> {
    let uid = current.session.user.id;
    let notice = state
        .db()
        .call(move |c| {
            let Some(n) = pl::pending_notice(c, uid)? else {
                return Ok(None);
            };
            let passkeys = store::passkeys::count(c, uid)?;
            Ok(Some(PasswordLinkNotice {
                made_by: n.made_by,
                made_at: n.made_at,
                set_at: n.set_at,
                from_label: n.from_label,
                from_ip: n.from_ip,
                passkeys,
            }))
        })
        .await?;
    Ok(Json(PasswordLinkNoticeResponse { notice }))
}

/// The person saw the notice (Continue To Mail): it is not shown again.
#[utoipa::path(
    post,
    path = "/account/password-link-notice/dismiss",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 204, description = "Dismissed"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
    )
)]
pub async fn dismiss_notice(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<StatusCode> {
    let uid = current.session.user.id;
    let now = state.clock().now();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            pl::dismiss_notice(&tx, uid, now)?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// The server command
// ---------------------------------------------------------------------------

/// The person's page; the token follows after `#` (never sent in a request
/// line or a `Referer`).
pub const SET_PASSWORD_PATH: &str = "/set-password";

/// The link to give the person: `<origin>/set-password#<token>` (`origin`
/// without a trailing `/`, or empty for the path alone).
#[must_use]
pub fn link_url(origin: &str, token: &str) -> String {
    format!(
        "{}{SET_PASSWORD_PATH}#{token}",
        origin.trim_end_matches('/')
    )
}

/// What `make-password-link` made.
#[derive(Debug)]
pub struct CommandLink {
    /// The person's address.
    pub email: String,
    /// The token, to print once.
    pub token: zeroize::Zeroizing<String>,
    /// When it stops working.
    pub expires_at: i64,
    /// The current password was stopped.
    pub password_stopped: bool,
}

/// `wemailit-server make-password-link <email>` (D11): for an administrator
/// who forgot their own password (typically the only one). Makes a link as
/// Reset WeMailIt Password does, with the actor "server command": not for
/// people without a WeMailIt password or blocked people; no rate limit (it
/// needs access to the server). `stop` stops the current password and ends the
/// person's sessions. The caller prints the token once; it is never stored.
///
/// Works on the database directly, so it can run while the server is running,
/// in one transaction under the server's write lock. Runs on a thread of its
/// own, so it may be called from anywhere.
///
/// # Errors
///
/// No server schema, setup not done, no such person, no WeMailIt password,
/// blocked, or database errors.
pub fn make_from_command(
    database: &wemailit_sql::PgConfig,
    email: &str,
    reason: Option<&str>,
    stop: bool,
    now: i64,
) -> anyhow::Result<CommandLink> {
    let normalized = crate::settings::normalize_email(email)
        .ok_or_else(|| anyhow::anyhow!("{email:?} is not a valid email address"))?;
    std::thread::scope(|s| {
        match s
            .spawn(|| make_in_database(database, &normalized, reason, stop, now))
            .join()
        {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

fn make_in_database(
    database: &wemailit_sql::PgConfig,
    normalized: &str,
    reason: Option<&str>,
    stop: bool,
    now: i64,
) -> anyhow::Result<CommandLink> {
    use anyhow::Context;
    let conn = store::open_existing(database)?;
    let tx = store::write_tx(&conn).context("the database is busy; try again")?;
    anyhow::ensure!(
        store::setup_completed(&tx)?,
        "this server has not been set up yet"
    );
    let Some((target, _)) = store::user_with_password(&tx, normalized)? else {
        anyhow::bail!("there is no person with the email address {normalized}");
    };
    match refusal(&tx, None, &target)? {
        None => {}
        Some(PasswordLinkRefusal::NoPassword) => anyhow::bail!(
            "{normalized} has no WeMailIt password (they sign in with their mailbox password or \
             single sign-on); nothing was made"
        ),
        Some(PasswordLinkRefusal::Blocked) => {
            anyhow::bail!("{normalized} is blocked; unblock them first; nothing was made")
        }
        Some(
            PasswordLinkRefusal::Yourself
            | PasswordLinkRefusal::AdministratorFromRecovery
            | PasswordLinkRefusal::AdministratorOutOfReach,
        ) => {
            unreachable!("the server command is nobody and no recovery session")
        }
    }
    let reason = reason
        .map(|r| super::auth::audit_target(r.trim()))
        .filter(|r| !r.is_empty());
    let maker = Maker {
        user: None,
        client_ip: None,
        from_recovery: false,
    };
    let made = make_in_tx(&tx, &maker, &target, stop, reason.as_deref(), now)?;
    tx.commit()?;
    Ok(CommandLink {
        email: target.email,
        token: made.token.value,
        expires_at: made.expires_at,
        password_stopped: stop,
    })
}
