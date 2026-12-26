//! Two-step verification at sign-in: the pending sign-in between the first step
//! (a password) and the session.
//!
//! # The pending sign-in
//!
//! When a password is accepted and a second step is needed (the person has
//! two-step verification on, or must set it up now; see
//! [`crate::two_step::plan`]), no session is created. Instead the answer is `202`
//! with a [`PendingSignInResponse`] and a separate cookie,
//! `__Host-wemailit_pending` (`HttpOnly`, `Secure`, `SameSite=Strict`, a 256-bit
//! random token stored only as SHA-256), which lives at most
//! [`crate::two_step::PENDING_CODE_SECONDS`] (or, while two-step verification is
//! being set up, [`crate::two_step::PENDING_SET_UP_SECONDS`]). A session the
//! browser already has is left alone until the second step is done: only then,
//! when the new session opens, is it deleted (so a sign-in that never finishes,
//! for example one started from another site's link, ends nobody's session).
//!
//! A pending sign-in is **not authenticated**: it is not in the sessions table,
//! so every route outside this module answers it exactly like a request without
//! a cookie (`401 unauthenticated`). Only the routes of the access class
//! [`super::Access::PendingSignIn`] accept it: show it, enter a code or a
//! recovery code, set up two-step verification when required, save the recovery
//! codes, and cancel. The session is created only when the second step is done,
//! with a new token; it records the second step (`code`, `recovery_code`,
//! `trusted_browser`) separately from the sign-in method.
//!
//! Unsafe requests need `X-CSRF-Token`: HMAC of the pending token with its own
//! purpose (`pending`), so it never validates as a session's token.
//!
//! # Throttling
//!
//! Every request to these routes counts against a per-address window
//! ([`crate::throttle::Policies::two_step_ip_requests`]). Codes and recovery codes
//! (here, when turning it on, and in "Confirm It Is You") share one lock per
//! **account** ([`crate::throttle::Policies::two_step_codes`]: 5 wrong in a row,
//! then 30 seconds doubling to 15 minutes); the failure is counted before the code
//! is checked, under the throttle's lock, so parallel guesses cannot pass the
//! check together. Checking a code is an HMAC, so there is no hashing pool or
//! server-wide ceiling to exhaust; a lock per account cannot be raised by
//! anyone who does not know the password.
//!
//! # Mailbox Login
//!
//! With "add the mailbox automatically", nothing is stored before the second
//! step: the mailbox password waits in memory ([`DeferredMailboxes`], bounded,
//! expiring with the pending sign-in, lost on restart) and the mailbox is added
//! only when the session opens. The Mail Server that checked the password must
//! still be the one that checks Mailbox Login passwords then.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::collections::HashMap;
use std::sync::Mutex;

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
    response::{AppendHeaders, IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn as Connection;
use zeroize::Zeroizing;

use super::auth::{
    session_cookie, start_session, SessionMethod, SessionProof, SessionResponse, SessionStart,
};
use super::error::{ApiError, ApiResult, AppError};
use super::extract::{
    clear_cookie, cookie, csrf_header, set_cookie, ApiJson, ClientIp, CookieSpec,
};
use crate::crypto::{hash_token, Keyring, Token};
use crate::settings::{MailServer, SecretString};
use crate::store::{
    self, CodesReason, NewAudit, NewPendingSignIn, PendingSignIn, PendingStage, RequiredFor,
    SecondStep, SessionKind, TwoStepSettings, User,
};
use crate::throttle::{ReservedFailure, Scope};
use crate::two_step::{self as ts, CodeCheck, FirstStep, Plan};
use crate::AppState;

/// CSRF purpose of pending sign-ins.
pub(super) const CSRF_PURPOSE: &[u8] = b"pending";

/// The pending sign-in cookie's attributes. `Strict`: it is only ever needed by
/// the web client's own requests.
pub fn pending_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_pending"
        } else {
            "wemailit_pending"
        },
        same_site: "Strict",
        secure: state.secure_cookies(),
    }
}

/// The trusted-browser cookie's attributes. `Strict`: it is read only by the
/// sign-in request, which the web client sends itself; it is never needed on a
/// cross-site navigation.
pub fn trusted_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_trusted"
        } else {
            "wemailit_trusted"
        },
        same_site: "Strict",
        secure: state.secure_cookies(),
    }
}

// ---------------------------------------------------------------------------
// Deferred "add the mailbox automatically"
// ---------------------------------------------------------------------------

/// Most Mailbox Login sign-ins waiting for their second step with a mailbox to
/// add. Beyond this the mailbox is not added automatically (the person can sign
/// in again later); the sign-in itself is not affected.
pub const MAX_DEFERRED_MAILBOXES: usize = 1000;

/// A mailbox to add once the second step is done.
pub(crate) struct DeferredMailbox {
    pub(crate) user_id: i64,
    pub(crate) server: MailServer,
    pub(crate) email: String,
    pub(crate) password: SecretString,
    pub(crate) expires_at: i64,
}

/// Mailboxes waiting for the second step, by pending sign-in token hash.
#[derive(Default)]
pub struct DeferredMailboxes {
    map: Mutex<HashMap<[u8; 32], DeferredMailbox>>,
}

impl std::fmt::Debug for DeferredMailboxes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeferredMailboxes")
    }
}

impl DeferredMailboxes {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<[u8; 32], DeferredMailbox>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps `mailbox` for the pending sign-in `hash`. `false` when full.
    pub(crate) fn put(&self, hash: [u8; 32], mailbox: DeferredMailbox, now: i64) -> bool {
        let mut map = self.lock();
        map.retain(|_, m| m.expires_at > now);
        if map.len() >= MAX_DEFERRED_MAILBOXES {
            return false;
        }
        map.insert(hash, mailbox);
        true
    }

    /// Takes the mailbox of the pending sign-in `hash`, if it has not expired.
    /// Removed in any case (the password is zeroed when it is dropped).
    pub(crate) fn take(&self, hash: &[u8; 32], now: i64) -> Option<DeferredMailbox> {
        self.lock().remove(hash).filter(|m| m.expires_at > now)
    }

    /// Drops the mailbox of the pending sign-in `hash`, if any.
    pub(crate) fn forget(&self, hash: &[u8; 32]) {
        drop(self.lock().remove(hash));
    }

    /// Drops every mailbox waiting for a pending sign-in of the person, except
    /// the one of `keep` (their pending sign-ins were deleted).
    pub(crate) fn forget_user(&self, user_id: i64, keep: Option<&[u8; 32]>) {
        self.lock()
            .retain(|h, m| m.user_id != user_id || keep.is_some_and(|k| k == h));
    }

    /// The pending sign-in `hash` now ends at `expires_at`: so does its mailbox.
    pub(crate) fn extend(&self, hash: &[u8; 32], expires_at: i64) {
        if let Some(m) = self.lock().get_mut(hash) {
            m.expires_at = expires_at;
        }
    }

    /// Drops expired mailboxes, and those among `checked` whose pending sign-in
    /// is gone (`live`: the ones of `checked` still in the database). Mailboxes
    /// added after the check are kept.
    pub(crate) fn retain_live(
        &self,
        now: i64,
        checked: &[[u8; 32]],
        live: &std::collections::HashSet<[u8; 32]>,
    ) {
        self.lock()
            .retain(|h, m| m.expires_at > now && (live.contains(h) || !checked.contains(h)));
    }

    /// The pending sign-ins with a mailbox waiting.
    pub(crate) fn hashes(&self) -> Vec<[u8; 32]> {
        self.lock().keys().copied().collect()
    }

    /// How many are waiting (for tests and diagnostics).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether none is waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

/// The person of a pending sign-in.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingUser {
    /// Full name.
    pub name: String,
    /// Email address.
    pub email: String,
}

/// A pending sign-in: the password was accepted, a second step is needed.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
pub struct PendingSignInResponse {
    /// `code`: enter a code or a recovery code; `set_up`: two-step verification
    /// must be set up first; `codes`: save the recovery codes, then finish.
    pub stage: PendingStage,
    /// Who is signing in.
    pub user: PendingUser,
    /// How the first step was done (`recovery` for the recovery sign-in).
    pub method: SessionMethod,
    /// `standard` or `recovery`.
    pub kind: SessionKind,
    /// Offer "Trust This Browser For 30 Days" (stage `code` of a standard sign-in
    /// while the administrator allows it).
    pub trust_browser_offered: bool,
    /// Why set-up is required (stage `set_up`), else `null`.
    pub required_for: Option<RequiredFor>,
    /// Why recovery codes are shown (stage `codes`), else `null`.
    pub codes_reason: Option<CodesReason>,
    /// Stage `code`: "Use A Security Key" is offered (the person has a usable
    /// key and the administrator allows keys as the second step); offered
    /// first. Stage `set_up`: adding one security key is offered beside the
    /// authenticator app (passkeys.html, D8, D30).
    pub security_key_offered: bool,
    /// Stage `code`: a code or a recovery code is accepted (two-step
    /// verification is on). `false` while it is off and must be turned on
    /// with the person's key (D9).
    pub code_offered: bool,
    /// Stage `code`: the person has an authenticator app, so a code from it can
    /// pass. With `codeOffered` and without it, only a recovery code passes
    /// (no app, and no key usable now: passkeys.html, D9); the page offers
    /// the code field only when this is `true`.
    pub app_offered: bool,
    /// When the pending sign-in ends (Unix seconds); sign in again after that.
    pub expires_at: i64,
    /// Send this in `X-CSRF-Token` on the `/auth/two-step` POST requests. Keep it
    /// in memory only.
    pub csrf_token: String,
}

/// A new authenticator secret to scan or type. Shown once; never returned again.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TwoStepSetupResponse {
    /// The secret, base32 (32 characters, no spaces).
    pub setup_key: String,
    /// The same as an `otpauth://totp/...` URI, for the QR code.
    pub otpauth_uri: String,
    /// The account name shown in the app (the email address).
    pub account: String,
    /// The issuer shown in the app.
    #[schema(example = "WeMailIt")]
    pub issuer: String,
    /// Always `SHA1`.
    #[schema(example = "SHA1")]
    pub algorithm: String,
    /// Always 6.
    pub digits: u32,
    /// Always 30 (seconds).
    pub period: i64,
    /// Until when the secret can be confirmed with a code.
    pub expires_at: i64,
}

/// New recovery codes. Shown once; the server keeps only hashes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodesResponse {
    /// Ten codes, `XXXXX-XXXXX`.
    pub codes: Vec<String>,
}

/// The answer to a recovery code at sign-in.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodeSignInResponse {
    /// Unused recovery codes left.
    pub recovery_codes_left: i64,
    /// The session (cookie set), or `null` when that was the last code: the
    /// pending sign-in moved to stage `codes`; make new codes, then finish.
    pub session: Option<SessionResponse>,
}

// ---------------------------------------------------------------------------
// After the first step
// ---------------------------------------------------------------------------

/// A first step that succeeded, and what the request carried.
#[derive(Debug, Clone)]
pub struct FirstStepDone {
    kind: SessionKind,
    method: String,
    verified_endpoint: Option<String>,
    ip_text: String,
    label: String,
    replaces: Option<[u8; 32]>,
    trusted: Option<[u8; 32]>,
    relink: Option<store::PendingRelink>,
    /// The key of a passkey sign-in (the method stays `local_accounts`, D7).
    passkey_id: Option<i64>,
    /// The relying party id of this server, when passkeys can work here.
    rp_id: Option<String>,
    /// For single sign-on: when the provider says the person signed in there.
    provider_auth_at: Option<i64>,
}

impl FirstStepDone {
    /// A passkey sign-in with the key `passkey_id` (passkeys.html, D7): the
    /// session is recorded under the root method with `first_step = passkey`
    /// and second step `passkey`.
    #[must_use]
    pub fn with_passkey(mut self, passkey_id: i64) -> Self {
        self.passkey_id = Some(passkey_id);
        self
    }
    /// A single sign-on that re-links its identity to the person: the link is
    /// made in the transaction that opens the session, at once or after the
    /// second step ([`store::complete_relink`]).
    #[must_use]
    pub fn with_relink(mut self, relink: Option<store::PendingRelink>) -> Self {
        self.relink = relink;
        self
    }

    /// When the provider says the person signed in there (single sign-on).
    #[must_use]
    pub fn with_provider_auth_at(mut self, at: Option<i64>) -> Self {
        self.provider_auth_at = at;
        self
    }

    /// Collects the cookies (session to replace, trusted browser) and label of
    /// the request.
    pub fn from_request(
        state: &AppState,
        headers: &HeaderMap,
        kind: SessionKind,
        method: &str,
        verified_endpoint: Option<String>,
        ip_text: String,
    ) -> Self {
        Self {
            kind,
            method: if kind == SessionKind::Recovery {
                store::SESSION_METHOD_RECOVERY.to_owned()
            } else {
                method.to_owned()
            },
            verified_endpoint,
            ip_text,
            label: super::auth::label_of(headers),
            replaces: cookie(headers, session_cookie(state).name).map(|t| hash_token(&t)),
            trusted: cookie(headers, trusted_cookie(state).name).map(|t| hash_token(&t)),
            relink: None,
            passkey_id: None,
            provider_auth_at: None,
            rp_id: super::passkeys::relying_party(state).map(|rp| rp.id),
        }
    }
}

/// Makes a single sign-on re-link (inside the transaction that opens the
/// session), checking every re-link rule again, and records it as
/// `sso.relinked`. Returns the reason class when it can no longer be made (then
/// nothing changed).
fn make_relink(
    conn: &Connection,
    user: &User,
    r: &store::PendingRelink,
    ip_text: &str,
    now: i64,
) -> anyhow::Result<Result<(), &'static str>> {
    let provider = match store::complete_relink(conn, user.id, r, now)? {
        Ok(p) => p,
        Err(why) => return Ok(Err(why)),
    };
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action: "sso.relinked",
            client_ip: Some(ip_text),
            details: serde_json::json!({ "provider": provider.slug }),
        },
        now,
    )?;
    Ok(Ok(()))
}

/// A pending sign-in whose re-link can no longer be made: it ends, and the
/// refusal is recorded like any single sign-on refusal.
fn end_relink_sign_in(
    conn: &Connection,
    p: &PendingSignIn,
    hash: &[u8; 32],
    why: &str,
    now: i64,
) -> anyhow::Result<()> {
    store::delete_pending_sign_in(conn, hash)?;
    let provider = match &p.relink {
        Some(r) => store::providers(conn)?
            .into_iter()
            .find(|x| x.public_id == r.provider_id)
            .map_or_else(|| r.provider_id.clone(), |x| x.slug),
        None => String::new(),
    };
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(p.user.id),
            actor: &p.user.email,
            action: "auth.sso_refused",
            client_ip: p.client_ip.as_deref(),
            details: serde_json::json!({
                "provider": provider,
                "reason": why,
                "secondStep": true,
            }),
        },
        now,
    )
}

/// Whether a pending sign-in carries a re-link that can no longer be made. If
/// so, it is ended (see [`end_relink_sign_in`]); checked before any code or
/// set-up is used.
pub(super) fn relink_gone(
    conn: &Connection,
    p: &PendingSignIn,
    hash: &[u8; 32],
    now: i64,
) -> anyhow::Result<bool> {
    let Some(r) = &p.relink else {
        return Ok(false);
    };
    match store::relink_usable(conn, p.user.id, r, now)? {
        Ok(_) => Ok(false),
        Err(why) => {
            end_relink_sign_in(conn, p, hash, why, now)?;
            Ok(true)
        }
    }
}

/// What a sign-in opened.
pub enum Opened {
    /// A session.
    Session {
        /// Session token.
        token: Zeroizing<String>,
        /// Body.
        body: SessionResponse,
    },
    /// A pending sign-in.
    Pending {
        /// Pending sign-in token.
        token: Zeroizing<String>,
        /// Its hash.
        hash: [u8; 32],
        /// Body.
        body: PendingSignInResponse,
    },
}

pub(super) fn policy_of(conn: &Connection) -> anyhow::Result<crate::settings::TwoStepPolicy> {
    Ok(
        store::sign_in(conn)?.map_or_else(crate::settings::TwoStepPolicy::default, |s| {
            s.local.two_step_policy
        }),
    )
}

/// Whether a security key is offered at the pending sign-in's stage (see
/// [`PendingSignInResponse::security_key_offered`]).
pub(crate) fn key_offered(
    conn: &Connection,
    p: &PendingSignIn,
    rp_id: Option<&str>,
) -> anyhow::Result<bool> {
    if rp_id.is_none() || !store::passkeys::settings(conn)?.second_step {
        return Ok(false);
    }
    Ok(match p.stage {
        PendingStage::Code => store::passkeys::has_usable_key(conn, p.user.id, rp_id)?,
        PendingStage::SetUp => true,
        PendingStage::Codes => false,
    })
}

/// Whether the person has an authenticator app, at stage `code` (see
/// [`PendingSignInResponse::app_offered`]).
pub(crate) fn app_offered(conn: &Connection, p: &PendingSignIn) -> anyhow::Result<bool> {
    Ok(p.stage == PendingStage::Code && store::two_step_credential(conn, p.user.id)?.is_some())
}

fn pending_body(
    keys: &Keyring,
    token: &str,
    p: &PendingSignIn,
    settings: TwoStepSettings,
    (security_key_offered, app): (bool, bool),
) -> PendingSignInResponse {
    PendingSignInResponse {
        security_key_offered,
        code_offered: p.stage == PendingStage::Code && p.user.two_step_enabled,
        app_offered: app,
        stage: p.stage,
        user: PendingUser {
            name: p.user.name.clone(),
            email: p.user.email.clone(),
        },
        method: SessionMethod::of(&p.method),
        kind: p.kind,
        trust_browser_offered: p.stage == PendingStage::Code
            && p.kind == SessionKind::Standard
            && settings.allow_trusted_browsers,
        required_for: p.required_for,
        codes_reason: p.codes_reason,
        expires_at: p.expires_at,
        csrf_token: keys.csrf_token(CSRF_PURPOSE, token),
    }
}

fn signed_in_action(kind: SessionKind) -> &'static str {
    if kind == SessionKind::Recovery {
        "auth.recovery_signed_in"
    } else {
        "auth.signed_in"
    }
}

/// After a successful first step (inside the caller's transaction): opens the
/// session, or stores a pending sign-in when a second step is needed (see
/// [`ts::plan`]). Records it in the audit log with `details` plus the outcome.
///
/// # Errors
///
/// Database, crypto or random number generator failures.
#[allow(clippy::too_many_lines)] // one decision: session, pending, or codes first (D9)
pub fn open_after_first_step(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    first: &FirstStepDone,
    mut details: serde_json::Value,
    now: i64,
) -> anyhow::Result<Opened> {
    // Read the person again inside the transaction: two-step state may have changed.
    let user = store::user_by_id(conn, user.id)?
        .ok_or_else(|| anyhow::anyhow!("the person signing in no longer exists"))?;
    let policy = policy_of(conn)?;
    let settings = store::two_step_settings(conn)?;
    let step = FirstStep::of_method(&first.method);
    let trusted = match first.trusted {
        Some(hash)
            if first.passkey_id.is_none()
                && user.two_step_enabled
                && settings.allow_trusted_browsers
                && first.kind == SessionKind::Standard
                && step != FirstStep::Recovery =>
        {
            store::use_trusted_browser(conn, &hash, user.id, now)?
        }
        _ => false,
    };
    let decided = if first.passkey_id.is_some() {
        ts::plan_after_passkey(policy, &settings, &user)
    } else {
        // A key counts as usable for the second step only while the
        // administrator allows keys as the second step (D19, D31).
        let usable_key = first.rp_id.is_some()
            && store::passkeys::settings(conn)?.second_step
            && store::passkeys::has_usable_key(conn, user.id, first.rp_id.as_deref())?;
        ts::plan_with_keys(policy, &settings, &user, step, trusted, usable_key)
    };
    let (stage, required_for) = match decided {
        // L5: two-step verification is on but no recovery codes exist (the
        // page that was to show them was closed): a passkey sign-in asks for
        // new codes again, every time, until they are saved.
        Plan::Session(_)
            if first.passkey_id.is_some()
                && store::two_step_on(conn, user.id)?
                && store::recovery_codes_left(conn, user.id)? == 0 =>
        {
            return store_pending(
                conn,
                keys,
                user.clone(),
                first,
                PendingAt {
                    stage: PendingStage::Codes,
                    required_for: None,
                    codes_reason: Some(CodesReason::NoneLeft),
                    second_step: SecondStep::Passkey,
                },
                settings,
                details,
                now,
            );
        }
        Plan::Session(second_step) => {
            // A single sign-on re-link is made with the session it opens. The
            // caller checked it in this transaction a moment ago.
            if let Some(r) = &first.relink {
                if let Err(why) = make_relink(conn, &user, r, &first.ip_text, now)? {
                    anyhow::bail!("a re-link checked in this transaction cannot be made: {why}");
                }
            }
            // An added person joins with the session it opens (the caller
            // checked the claim in this transaction).
            if join_if_provisional(conn, &user, &first.ip_text, now)?.is_err() {
                anyhow::bail!("an invitation claim checked in this transaction is gone");
            }
            // The session this browser had ends only when the new one opens. A
            // sign-in that still needs its second step leaves it (and its
            // cookie) alone until that is done (`complete_in`).
            if let Some(old) = first.replaces {
                store::delete_session(conn, &old)?;
            }
            let (token, body) = start_session(
                conn,
                keys,
                &user,
                &SessionStart {
                    kind: first.kind,
                    method: &first.method,
                    second_step,
                    client_ip: Some(first.ip_text.clone()),
                    label: &first.label,
                    verified_endpoint: first.verified_endpoint.as_deref(),
                    replaces: None,
                    first_step: first
                        .passkey_id
                        .map(|_| store::passkeys::first_step::PASSKEY),
                    passkey_id: first.passkey_id,
                    proof: SessionProof::SignIn {
                        provider_auth_at: first.provider_auth_at,
                    },
                },
                now,
            )?;
            if let Some(obj) = details.as_object_mut() {
                obj.insert("secondStep".into(), second_step.as_str().into());
            }
            store::audit(
                conn,
                &NewAudit {
                    actor_user_id: Some(user.id),
                    actor: &user.email,
                    action: signed_in_action(first.kind),
                    client_ip: Some(&first.ip_text),
                    details,
                },
                now,
            )?;
            return Ok(Opened::Session { token, body });
        }
        Plan::Code => (PendingStage::Code, None),
        Plan::SetUp(why) => (PendingStage::SetUp, Some(why)),
        Plan::SaveCodes => {
            // D9: a passkey sign-in (both steps) of a person whose two-step
            // verification is off and must be on: it is turned on now, and
            // the session opens once new recovery codes are made and saved
            // (`POST /auth/two-step/recovery-codes`, then finish).
            store::passkeys::set_two_step_on(conn, user.id, now)?;
            let opened = store_pending(
                conn,
                keys,
                user.clone(),
                first,
                PendingAt {
                    stage: PendingStage::Codes,
                    required_for: None,
                    codes_reason: Some(CodesReason::SetUp),
                    second_step: SecondStep::Passkey,
                },
                settings,
                details,
                now,
            )?;
            if let Opened::Pending { hash, .. } = &opened {
                // Every session and other pending sign-in of the person ends,
                // as when two-step verification is turned on at sign-in.
                store::delete_user_sessions_except_pending(conn, user.id, hash)?;
                store::delete_user_trusted_browsers(conn, user.id)?;
                store::audit(
                    conn,
                    &NewAudit {
                        actor_user_id: Some(user.id),
                        actor: &user.email,
                        action: "two_step.turned_on",
                        client_ip: Some(&first.ip_text),
                        details: serde_json::json!({ "atSignIn": true, "with": "passkey" }),
                    },
                    now,
                )?;
            }
            return Ok(opened);
        }
    };
    store_pending(
        conn,
        keys,
        user,
        first,
        PendingAt {
            stage,
            required_for,
            codes_reason: None,
            second_step: SecondStep::None,
        },
        settings,
        details,
        now,
    )
}

/// Where a new pending sign-in starts.
struct PendingAt {
    stage: PendingStage,
    required_for: Option<RequiredFor>,
    codes_reason: Option<CodesReason>,
    second_step: SecondStep,
}

/// Stores a pending sign-in at `stage` and records it.
// `settings` is handed on to `pending_body`, which takes it by value.
#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
fn store_pending(
    conn: &Connection,
    keys: &Keyring,
    user: User,
    first: &FirstStepDone,
    at: PendingAt,
    settings: TwoStepSettings,
    mut details: serde_json::Value,
    now: i64,
) -> anyhow::Result<Opened> {
    let PendingAt {
        stage,
        required_for,
        codes_reason,
        second_step,
    } = at;
    let token = Token::generate()?;
    let expires_at = now
        + if stage == PendingStage::Code {
            ts::PENDING_CODE_SECONDS
        } else {
            ts::PENDING_SET_UP_SECONDS
        };
    let first_step = if first.passkey_id.is_some() {
        store::passkeys::first_step::PASSKEY
    } else {
        store::passkeys::first_step::of_method(&first.method)
    };
    store::insert_pending_sign_in(
        conn,
        &NewPendingSignIn {
            token_hash: &token.hash,
            user_id: user.id,
            kind: first.kind,
            method: &first.method,
            verified_endpoint: first.verified_endpoint.as_deref(),
            stage,
            required_for,
            client_ip: Some(&first.ip_text),
            label: &first.label,
            expires_at,
            // A re-link waits for the second step: nothing is linked and the
            // permission is not used until then (`complete_in`).
            relink: first.relink.as_ref(),
            first_step,
            second_step,
            passkey_id: first.passkey_id,
        },
        now,
    )?;
    if codes_reason.is_some() {
        store::advance_pending_sign_in(
            conn,
            &token.hash,
            stage,
            stage,
            second_step,
            codes_reason,
            expires_at,
        )?;
    }
    if let Some(obj) = details.as_object_mut() {
        obj.insert("stage".into(), stage.as_str().into());
        obj.insert(
            "recovery".into(),
            (first.kind == SessionKind::Recovery).into(),
        );
    }
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action: "auth.second_step_required",
            client_ip: Some(&first.ip_text),
            details,
        },
        now,
    )?;
    let pending = PendingSignIn {
        user,
        kind: first.kind,
        method: first.method.clone(),
        verified_endpoint: first.verified_endpoint.clone(),
        stage,
        second_step,
        required_for,
        codes_reason,
        client_ip: Some(first.ip_text.clone()),
        label: first.label.clone(),
        expires_at,
        relink: first.relink.clone(),
        first_step: first_step.to_owned(),
        passkey_id: first.passkey_id,
    };
    let offered = (
        key_offered(conn, &pending, first.rp_id.as_deref())?,
        app_offered(conn, &pending)?,
    );
    let body = pending_body(keys, &token.value, &pending, settings, offered);
    Ok(Opened::Pending {
        token: token.value,
        hash: token.hash,
        body,
    })
}

/// The response for [`Opened`]: `200` with the session cookie, or `202` with the
/// pending sign-in cookie (a session the browser already has is kept until the
/// second step is done). `extra` cookies are appended.
pub fn opened_response(state: &AppState, opened: Opened, extra: Vec<HeaderValue>) -> Response {
    let now = state.clock().now();
    let (status, mut cookies, body) = match opened {
        Opened::Session { token, body } => (
            StatusCode::OK,
            vec![
                set_cookie(session_cookie(state), &token, body.session.expires_at - now),
                clear_cookie(pending_cookie(state)),
            ],
            serde_json::to_value(&body),
        ),
        Opened::Pending { token, body, .. } => (
            StatusCode::ACCEPTED,
            vec![set_cookie(
                pending_cookie(state),
                &token,
                body.expires_at - now,
            )],
            serde_json::to_value(&body),
        ),
    };
    cookies.extend(extra);
    match body {
        Ok(body) => (
            status,
            AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c))),
            Json(body),
        )
            .into_response(),
        Err(e) => AppError::Internal(e.into()).into_response(),
    }
}

// ---------------------------------------------------------------------------
// Guard
// ---------------------------------------------------------------------------

/// The pending sign-in of the current request, inserted by the route guard.
#[derive(Debug, Clone)]
pub struct CurrentPending {
    /// The pending sign-in.
    pub pending: PendingSignIn,
    /// Hash of its token.
    pub token_hash: [u8; 32],
    /// Its CSRF token.
    pub csrf_token: String,
}

impl FromRequestParts<AppState> for CurrentPending {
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

/// The guard of [`super::Access::PendingSignIn`]: the per-address window, a live
/// pending sign-in cookie, and the CSRF token on unsafe methods.
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize(state: &AppState, req: &mut Request) -> Result<(), Box<Response>> {
    let now = state.clock().now();
    let (mut parts, body) = std::mem::take(req).into_parts();
    let ip = super::extract::client_ip(&mut parts, state).await;
    *req = Request::from_parts(parts, body);
    let limit = state.throttle().policies.two_step_ip_requests;
    if let Err(crate::throttle::RetryAfter(s)) =
        state
            .throttle()
            .hit_ip(Scope::TwoStepIpRequests, ip, limit, now)
    {
        return Err(Box::new(AppError::rate_limited(s).into_response()));
    }
    let spec = pending_cookie(state);
    let Some(token) = cookie(req.headers(), spec.name).map(Zeroizing::new) else {
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    let hash = hash_token(&token);
    let pending = state
        .db()
        .call(move |c| store::live_pending_sign_in(c, &hash, now))
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    let Some(pending) = pending else {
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
    let csrf_token = state.keys().csrf_token(CSRF_PURPOSE, &token);
    req.extensions_mut().insert(CurrentPending {
        pending,
        token_hash: hash,
        csrf_token,
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Codes: the per-account lock, and checking a code
// ---------------------------------------------------------------------------

/// A code attempt counted in advance against the person's lock.
pub(super) struct CodeAttempt {
    key: String,
    reserved: ReservedFailure,
}

/// Checks the person's code lock and counts this attempt as a failure in one
/// step (see [`crate::throttle::Throttle::reserve_failure`]).
pub(super) fn reserve_code_attempt(
    state: &AppState,
    user_id: i64,
    now: i64,
) -> ApiResult<CodeAttempt> {
    let throttle = state.throttle();
    let key = user_id.to_string();
    let reserved = throttle
        .reserve_failure(
            Scope::TwoStepCodes,
            &key,
            throttle.policies.two_step_codes,
            now,
        )
        .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))?;
    Ok(CodeAttempt { key, reserved })
}

/// The code was right: clears the person's failures.
pub(super) fn code_accepted(state: &AppState, attempt: &CodeAttempt, now: i64) {
    state
        .throttle()
        .success(Scope::TwoStepCodes, &attempt.key, now);
}

/// No code was checked (wrong stage, nothing to check against): gives the
/// failure back.
pub(super) fn code_not_checked(state: &AppState, attempt: &CodeAttempt, now: i64) {
    let throttle = state.throttle();
    throttle.release_failure(
        Scope::TwoStepCodes,
        &attempt.key,
        attempt.reserved,
        throttle.policies.two_step_codes,
        now,
    );
}

/// A wrong or reused code: the failure stands; a lock it started is recorded.
pub(super) async fn code_refused(
    state: &AppState,
    attempt: CodeAttempt,
    user: &User,
    ip_text: &str,
    now: i64,
) -> ApiResult<()> {
    let Some(secs) = attempt.reserved.lock else {
        return Ok(());
    };
    tracing::warn!(
        lock_seconds = secs,
        "two-step verification locked for one person after repeated wrong codes"
    );
    let (uid, email, ip) = (user.id, user.email.clone(), ip_text.to_owned());
    state
        .db()
        .call(move |c| {
            store::audit(
                c,
                &NewAudit {
                    actor_user_id: Some(uid),
                    actor: &email,
                    action: "two_step.locked",
                    client_ip: Some(&ip),
                    details: serde_json::json!({ "lockSeconds": secs }),
                },
                now,
            )
        })
        .await?;
    Ok(())
}

/// The outcome of checking a code against a person's confirmed secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CodeOutcome {
    /// Right, and recorded as the last accepted step.
    Accepted,
    /// Right, but already used (or used a moment ago by another request).
    AlreadyUsed,
    /// Wrong.
    Wrong,
    /// Two-step verification is off: nothing to check against.
    NotEnabled,
}

/// Checks `code` against the person's confirmed secret (inside the caller's
/// transaction) and records the step when it is accepted.
pub(super) fn verify_code_in(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    code: &str,
    now: i64,
) -> anyhow::Result<CodeOutcome> {
    let Some(cred) = store::two_step_credential(conn, user.id)? else {
        return Ok(CodeOutcome::NotEnabled);
    };
    let secret = keys.open(&ts::secret_slot(&user.public_id), &cred.sealed)?;
    Ok(match ts::check_code(&secret, code, now, cred.last_step) {
        CodeCheck::Accepted(step) => {
            if store::accept_two_step_step(conn, user.id, step, now)? {
                CodeOutcome::Accepted
            } else {
                CodeOutcome::AlreadyUsed
            }
        }
        CodeCheck::AlreadyUsed => CodeOutcome::AlreadyUsed,
        CodeCheck::Wrong => CodeOutcome::Wrong,
    })
}

/// Checks a recovery code (inside the caller's transaction) and uses it up.
/// Returns whether it was one of the person's unused codes.
pub(super) fn use_recovery_code_in(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    typed: &str,
    now: i64,
) -> anyhow::Result<bool> {
    let Some(normalized) = ts::normalize_recovery_code(typed) else {
        return Ok(false);
    };
    let key = ts::recovery_code_key(conn, keys, now)?;
    let hash = ts::recovery_code_hash(&key, &user.public_id, &normalized);
    store::consume_recovery_code(conn, user.id, &hash)
}

/// Starts setting up an authenticator app for `user` (inside the caller's
/// transaction): a new secret, sealed, owned by `owner_hash` until `expires_at`.
pub(super) fn start_set_up_in(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    owner_hash: &[u8; 32],
    now: i64,
    expires_at: i64,
) -> anyhow::Result<TwoStepSetupResponse> {
    let secret = ts::new_secret()?;
    let sealed = keys.seal(&ts::pending_secret_slot(&user.public_id), secret.as_slice())?;
    store::put_pending_two_step_secret(conn, user.id, owner_hash, &sealed, now, expires_at)?;
    let key = ts::base32(secret.as_slice());
    let uri = ts::otpauth_uri(&key, &user.email);
    Ok(TwoStepSetupResponse {
        setup_key: key.to_string(),
        otpauth_uri: uri.to_string(),
        account: user.email.clone(),
        issuer: ts::ISSUER.to_owned(),
        algorithm: "SHA1".to_owned(),
        digits: ts::DIGITS,
        period: ts::PERIOD,
        expires_at,
    })
}

/// The outcome of confirming a new authenticator secret.
pub(super) enum SetUpOutcome {
    /// Confirmed: two-step verification is on with the new secret. Recovery codes
    /// when they were (re)made.
    Confirmed(Option<Vec<Zeroizing<String>>>),
    /// The code is wrong.
    Wrong,
    /// No set-up was started by `owner_hash`, or it expired.
    NotStarted,
}

/// Confirms the unconfirmed secret owned by `owner_hash` with a code (inside the
/// caller's transaction). On success the secret becomes the person's secret (the
/// step of the code is the replay guard), and recovery codes are made when
/// `new_codes` or two-step verification was off.
pub(super) fn confirm_set_up_in(
    conn: &Connection,
    keys: &Keyring,
    user: &User,
    owner_hash: &[u8; 32],
    code: &str,
    new_codes: bool,
    now: i64,
) -> anyhow::Result<SetUpOutcome> {
    let Some(sealed) = store::pending_two_step_secret(conn, user.id, owner_hash, now)? else {
        return Ok(SetUpOutcome::NotStarted);
    };
    let secret = keys.open(&ts::pending_secret_slot(&user.public_id), &sealed)?;
    let CodeCheck::Accepted(step) = ts::check_code(&secret, code, now, i64::MIN) else {
        return Ok(SetUpOutcome::Wrong);
    };
    let was_enabled = store::two_step_on(conn, user.id)?;
    let sealed = keys.seal(&ts::secret_slot(&user.public_id), &secret)?;
    store::put_two_step_credential(conn, user.id, &sealed, step, now)?;
    store::delete_pending_two_step_secret(conn, user.id)?;
    let codes = if new_codes || !was_enabled {
        Some(ts::replace_recovery_codes(conn, keys, user, now)?)
    } else {
        None
    };
    Ok(SetUpOutcome::Confirmed(codes))
}

fn shown(codes: &[Zeroizing<String>]) -> RecoveryCodesResponse {
    RecoveryCodesResponse {
        codes: codes.iter().map(|c| c.to_string()).collect(),
    }
}

// ---------------------------------------------------------------------------
// Finishing a pending sign-in
// ---------------------------------------------------------------------------

/// A session opened from a pending sign-in.
pub(super) struct Completed {
    token: Zeroizing<String>,
    pub(super) body: SessionResponse,
    trusted: Option<Zeroizing<String>>,
}

/// How far a session is "Confirm It Is You" after its second step. A second step
/// set up in that very sign-in after a mailbox password proves no more than the
/// password, which does not stand for somebody who has a WeMailIt password.
fn proof_after_second_step(
    conn: &wemailit_sql::Conn,
    p: &PendingSignIn,
) -> anyhow::Result<SessionProof> {
    Ok(
        if p.required_for.is_some()
            && p.method == store::SESSION_METHOD_MAILBOX
            && store::password_facts(conn, p.user.id)?.0.is_some()
        {
            SessionProof::Keep(0)
        } else {
            SessionProof::SignIn {
                provider_auth_at: None,
            }
        },
    )
}

/// Turns the pending sign-in into a session (inside the caller's transaction).
/// Exactly one request can do it: the pending sign-in is deleted first. A
/// Mailbox Login sign-in fails (`401`) if the server that checks Mailbox Login
/// passwords changed meanwhile.
#[allow(clippy::too_many_arguments)]
pub(super) fn complete_in(
    conn: &Connection,
    keys: &Keyring,
    p: &PendingSignIn,
    hash: &[u8; 32],
    second_step: SecondStep,
    trust_browser: bool,
    ip_text: &str,
    replaces: Option<&[u8; 32]>,
    now: i64,
) -> anyhow::Result<Result<Completed, AppError>> {
    if !store::delete_pending_sign_in(conn, hash)? {
        return Ok(Err(AppError::unauthenticated()));
    }
    if p.method == store::SESSION_METHOD_MAILBOX {
        let server = store::mail_server(conn)?;
        let sign_in = store::sign_in(conn)?;
        let current = crate::mail::verifier_fingerprint(
            server.as_ref(),
            sign_in
                .as_ref()
                .filter(|s| s.mailbox.enabled)
                .map(|s| &s.mailbox),
        );
        if current.is_none() || current != p.verified_endpoint {
            return Ok(Err(AppError::unauthenticated()));
        }
    }
    // A single sign-on re-link is made only now, with the session, after every
    // re-link rule is checked again.
    if let Some(r) = &p.relink {
        if let Err(why) = make_relink(conn, &p.user, r, ip_text, now)? {
            end_relink_sign_in(conn, p, hash, why, now)?;
            return Ok(Err(AppError::unauthenticated()));
        }
    }
    // An added person becomes a person only now, with the session: the
    // invitation is used up and `sso.person_joined` recorded here.
    let Ok(joined) = join_if_provisional(conn, &p.user, ip_text, now)? else {
        // Not reached after `completion_refused` (the caller rolls back).
        return Ok(Err(AppError::unauthenticated()));
    };
    // Only now, with the new session about to open, does the session this
    // browser had before end (see `open_after_first_step`).
    if let Some(old) = replaces {
        store::delete_session(conn, old)?;
    }
    let proof = proof_after_second_step(conn, p)?;
    let (token, body) = start_session(
        conn,
        keys,
        &p.user,
        &SessionStart {
            kind: p.kind,
            method: &p.method,
            second_step,
            client_ip: Some(ip_text.to_owned()),
            label: &p.label,
            verified_endpoint: p.verified_endpoint.as_deref(),
            replaces: None,
            first_step: Some(&p.first_step),
            passkey_id: p.passkey_id,
            proof,
        },
        now,
    )?;
    let settings = store::two_step_settings(conn)?;
    let trusted = if trust_browser
        && p.kind == SessionKind::Standard
        && matches!(second_step, SecondStep::Code | SecondStep::SecurityKey)
        && settings.allow_trusted_browsers
    {
        let t = Token::generate()?;
        let public_id = super::admin::new_public_id()?;
        store::insert_trusted_browser(
            conn,
            &store::NewTrustedBrowser {
                token_hash: &t.hash,
                public_id: &public_id,
                user_id: p.user.id,
                label: &p.label,
                client_ip: Some(ip_text),
                expires_at: now + ts::TRUSTED_BROWSER_SECONDS,
            },
            now,
        )?;
        Some(t.value)
    } else {
        None
    };
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(p.user.id),
            actor: &p.user.email,
            action: signed_in_action(p.kind),
            client_ip: Some(ip_text),
            details: serde_json::json!({
                "method": SessionMethod::of(&p.method),
                "secondStep": second_step.as_str(),
                "browserTrusted": trusted.is_some(),
                "relinked": p.relink.is_some(),
                "added": joined,
            }),
        },
        now,
    )?;
    Ok(Ok(Completed {
        token,
        body,
        trusted,
    }))
}

/// The session this browser had before a sign-in (its session cookie), which the
/// new session replaces once the sign-in is complete.
pub(super) fn replaced_session(state: &AppState, headers: &HeaderMap) -> Option<[u8; 32]> {
    cookie(headers, session_cookie(state).name).map(|t| hash_token(&t))
}

/// The response for a session opened from a pending sign-in: session cookie,
/// pending cookie cleared, trusted-browser cookie when one was made.
pub(super) fn completed_cookies(state: &AppState, c: &Completed) -> Vec<HeaderValue> {
    let now = state.clock().now();
    let mut cookies = vec![
        set_cookie(
            session_cookie(state),
            &c.token,
            c.body.session.expires_at - now,
        ),
        clear_cookie(pending_cookie(state)),
    ];
    if let Some(t) = &c.trusted {
        cookies.push(set_cookie(
            trusted_cookie(state),
            t,
            ts::TRUSTED_BROWSER_SECONDS,
        ));
    }
    cookies
}

/// Drops deferred mailboxes whose pending sign-in expired or was deleted (a
/// password change, signing out other sessions, turning two-step verification
/// on, an administrator's reset or settings change, or the `reset-two-step`
/// command run in another process). [`AppState::spawn_housekeeping`] runs it
/// every minute; the routes that end a pending sign-in drop its mailbox at once.
///
/// # Errors
///
/// Database errors.
pub async fn sweep_deferred_mailboxes(state: &AppState) -> anyhow::Result<()> {
    let now = state.clock().now();
    let checked = state.deferred_mailboxes().hashes();
    if checked.is_empty() {
        return Ok(());
    }
    let query = checked.clone();
    let live = state
        .db()
        .call(move |c| store::live_pending_hashes(c, &query, now))
        .await?;
    state.deferred_mailboxes().retain_live(now, &checked, &live);
    Ok(())
}

/// Why a pending sign-in cannot become a session now, checked inside the
/// transaction **before** any code or recovery code is checked, so that a
/// sign-in that cannot finish never uses one up: the pending sign-in is gone,
/// expired or no longer at `stage`, (Mailbox Login) the server that checks
/// Mailbox Login passwords changed meanwhile, or (single sign-on re-link) the
/// re-link can no longer be made, for example the permission was used by another
/// sign-in, cancelled or withdrawn (in both cases the pending sign-in is deleted).
pub(super) fn completion_refused(
    conn: &Connection,
    p: &PendingSignIn,
    hash: &[u8; 32],
    stage: PendingStage,
    now: i64,
) -> anyhow::Result<Option<(AppError, bool)>> {
    match store::live_pending_sign_in(conn, hash, now)? {
        None => return Ok(Some((AppError::unauthenticated(), true))),
        Some(fresh) if fresh.stage != stage => return Ok(Some((AppError::wrong_step(), false))),
        Some(_) => {}
    }
    if p.method == store::SESSION_METHOD_MAILBOX {
        let server = store::mail_server(conn)?;
        let sign_in = store::sign_in(conn)?;
        let current = crate::mail::verifier_fingerprint(
            server.as_ref(),
            sign_in
                .as_ref()
                .filter(|s| s.mailbox.enabled)
                .map(|s| &s.mailbox),
        );
        if current.is_none() || current != p.verified_endpoint {
            store::delete_pending_sign_in(conn, hash)?;
            return Ok(Some((AppError::unauthenticated(), true)));
        }
    }
    if relink_gone(conn, p, hash, now)? || provisional_gone(conn, p, hash, now)? {
        return Ok(Some((AppError::unauthenticated(), true)));
    }
    Ok(None)
}

/// Whether the pending sign-in is a provisional person's (an added person's
/// first single sign-on) whose invitation claim is gone (cancelled, or withdrawn
/// by a provider change). If so, the sign-in ends and the provisional person is
/// deleted (checked before any code or set-up is used).
pub(super) fn provisional_gone(
    conn: &Connection,
    p: &PendingSignIn,
    hash: &[u8; 32],
    now: i64,
) -> anyhow::Result<bool> {
    let provisional = store::user_by_id(conn, p.user.id)?.is_some_and(|u| u.provisional);
    if !provisional || store::has_invitation_claim(conn, p.user.id, now)? {
        return Ok(false);
    }
    store::delete_pending_sign_in(conn, hash)?;
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(p.user.id),
            actor: &p.user.email,
            action: "auth.sso_refused",
            client_ip: p.client_ip.as_deref(),
            details: serde_json::json!({ "reason": "not_added", "secondStep": true }),
        },
        now,
    )?;
    store::delete_orphan_provisional_people(conn, now)?;
    Ok(true)
}

/// An added person's first single sign-on opens its session (inside that
/// transaction): a provisional person becomes a person, the invitation is used
/// up and `sso.person_joined` is recorded. `Ok(false)` for anyone else, `Err(())`
/// when the claim is gone (nothing changed).
fn join_if_provisional(
    conn: &Connection,
    user: &User,
    ip_text: &str,
    now: i64,
) -> anyhow::Result<Result<bool, ()>> {
    let invitation = match store::finish_provisional(conn, user.id, now)? {
        Ok(None) => return Ok(Ok(false)),
        Ok(Some(invitation)) => invitation,
        Err(()) => return Ok(Err(())),
    };
    let provider = store::providers(conn)?
        .into_iter()
        .find(|x| x.public_id == invitation.provider_id)
        .map_or_else(|| invitation.provider_id.clone(), |x| x.slug);
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action: "sso.person_joined",
            client_ip: Some(ip_text),
            details: serde_json::json!({
                "provider": provider,
                "invitationId": invitation.public_id,
                "addedBy": invitation.created_by,
                "addedAt": invitation.created_at,
            }),
        },
        now,
    )?;
    Ok(Ok(true))
}

/// Why a code was not turned into a session.
enum CodeFailure {
    /// The code was checked and refused.
    Code(CodeOutcome),
    /// The sign-in could not finish; no code was checked.
    Refused(AppError, bool),
}

/// After a Mailbox Login sign-in finished its second step: adds the mailbox that
/// was waiting for it.
pub(super) async fn add_deferred_mailbox(
    state: &AppState,
    p: &PendingSignIn,
    hash: &[u8; 32],
    now: i64,
) {
    let Some(d) = state.deferred_mailboxes().take(hash, now) else {
        return;
    };
    if d.user_id != p.user.id || p.method != store::SESSION_METHOD_MAILBOX {
        return;
    }
    super::mailbox_login::add_mailbox(state, &p.user, &d.server, &d.email, &d.password).await;
}

pub(super) fn refuse_stage(p: &PendingSignIn, stage: PendingStage) -> ApiResult<()> {
    if p.stage == stage {
        Ok(())
    } else {
        Err(AppError::wrong_step())
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The pending sign-in of this browser.
#[utoipa::path(
    get,
    path = "/auth/two-step",
    tag = "auth",
    security(("pendingSignIn" = [])),
    responses(
        (status = 200, description = "The pending sign-in", body = PendingSignInResponse),
        (status = 401, description = "`unauthenticated`: none, or it expired", body = ApiError),
        (status = 429, description = "`rate_limited`: too many requests from this address", body = ApiError),
    )
)]
pub async fn get_pending(
    State(state): State<AppState>,
    current: CurrentPending,
) -> ApiResult<Json<PendingSignInResponse>> {
    let rp_id = super::passkeys::relying_party(&state).map(|rp| rp.id);
    let p = current.pending.clone();
    let (settings, offered) = state
        .db()
        .call(move |c| {
            Ok((
                store::two_step_settings(c)?,
                (key_offered(c, &p, rp_id.as_deref())?, app_offered(c, &p)?),
            ))
        })
        .await?;
    let mut body = pending_body(state.keys(), "", &current.pending, settings, offered);
    body.csrf_token = current.csrf_token;
    Ok(Json(body))
}

/// A code from the authenticator app.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodeRequest {
    /// Six digits (spaces are ignored).
    #[schema(value_type = String, write_only, example = "123456")]
    pub code: SecretString,
    /// Trust this browser for 30 days (only honoured when offered).
    #[serde(default)]
    pub trust_browser: bool,
}

/// Enter a code: opens the session.
///
/// Wrong and reused codes count towards a lock per account (5 in a row, then 30
/// seconds doubling to 15 minutes), shared with recovery codes.
#[utoipa::path(
    post,
    path = "/auth/two-step/code",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = CodeRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set (and the trusted-browser cookie when asked and allowed), pending cookie cleared", body = SessionResponse),
        (status = 401, description = "`unauthenticated`: no pending sign-in, or it expired", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`: the pending sign-in is not at stage `code`", body = ApiError),
        (status = 422, description = "`invalid_code` or `code_already_used`", body = ApiError),
        (status = 429, description = "`rate_limited`: locked after wrong codes, or too many requests (`Retry-After`)", body = ApiError),
    )
)]
pub async fn submit_code(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<CodeRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::Code)?;
    let attempt = reserve_code_attempt(&state, p.user.id, now)?;
    let st = state.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let pending = p.clone();
    let ip_for_tx = ip_text.clone();
    let replaces = replaced_session(&state, &headers);
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if let Some((e, ended)) =
                completion_refused(&tx, &pending, &hash, PendingStage::Code, now)?
            {
                tx.commit()?;
                return Ok(Err(CodeFailure::Refused(e, ended)));
            }
            let outcome = verify_code_in(&tx, st.keys(), &pending.user, body.code.expose(), now)?;
            if outcome != CodeOutcome::Accepted {
                tx.commit()?;
                return Ok(Err(CodeFailure::Code(outcome)));
            }
            match complete_in(
                &tx,
                st.keys(),
                &pending,
                &hash,
                SecondStep::Code,
                body.trust_browser,
                &ip_for_tx,
                replaces.as_ref(),
                now,
            )? {
                Ok(done) => {
                    tx.commit()?;
                    Ok(Ok(done))
                }
                // Not reached after `completion_refused`; if it were, the
                // transaction is rolled back so the code is not used up.
                Err(e) => Ok(Err(CodeFailure::Refused(e, true))),
            }
        })
        .await;
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => return Err(e.into()),
    };
    match outcome {
        Ok(done) => {
            code_accepted(&state, &attempt, now);
            let cookies = completed_cookies(&state, &done);
            add_deferred_mailbox(&state, &p, &hash, now).await;
            Ok((
                AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c))),
                Json(done.body),
            )
                .into_response())
        }
        Err(CodeFailure::Refused(e, ended)) => {
            // No code was checked: the attempt is given back.
            code_not_checked(&state, &attempt, now);
            if ended {
                state.deferred_mailboxes().forget(&hash);
            }
            Err(e)
        }
        Err(CodeFailure::Code(CodeOutcome::NotEnabled)) => {
            // Two-step verification was turned off (reset) meanwhile.
            code_not_checked(&state, &attempt, now);
            Err(AppError::wrong_step())
        }
        Err(CodeFailure::Code(CodeOutcome::AlreadyUsed)) => {
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            Err(AppError::code_already_used())
        }
        Err(CodeFailure::Code(_)) => {
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            Err(AppError::invalid_code())
        }
    }
}

/// A recovery code.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryCodeRequest {
    /// `XXXXX-XXXXX` (case, spaces and dashes do not matter).
    #[schema(value_type = String, write_only)]
    pub code: SecretString,
}

/// Enter a recovery code instead of a code. Each works once.
///
/// Opens the session; never trusts the browser. When that was the last code, no
/// session opens yet: the pending sign-in moves to stage `codes` (make new codes,
/// then finish). Counts towards the same lock as codes.
#[utoipa::path(
    post,
    path = "/auth/two-step/recovery-code",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = RecoveryCodeRequest,
    responses(
        (status = 200, description = "Accepted; session cookie set unless no codes are left", body = RecoveryCodeSignInResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`", body = ApiError),
        (status = 422, description = "`invalid_code`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: checks first, then the code, then the last-code case
pub async fn submit_recovery_code(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<RecoveryCodeRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::Code)?;
    if !p.user.two_step_enabled {
        return Err(AppError::wrong_step());
    }
    let attempt = reserve_code_attempt(&state, p.user.id, now)?;
    let st = state.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let pending = p.clone();
    let ip_for_tx = ip_text.clone();
    let replaces = replaced_session(&state, &headers);
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Checked before the code, so a sign-in that cannot finish never
            // uses a recovery code up.
            if let Some((e, ended)) =
                completion_refused(&tx, &pending, &hash, PendingStage::Code, now)?
            {
                tx.commit()?;
                return Ok(Err(CodeFailure::Refused(e, ended)));
            }
            if !use_recovery_code_in(&tx, st.keys(), &pending.user, body.code.expose(), now)? {
                return Ok(Err(CodeFailure::Code(CodeOutcome::Wrong)));
            }
            let left = store::recovery_codes_left(&tx, pending.user.id)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(pending.user.id),
                    actor: &pending.user.email,
                    action: "two_step.recovery_code_used",
                    client_ip: Some(&ip_for_tx),
                    details: serde_json::json!({ "recoveryCodesLeft": left, "signIn": true }),
                },
                now,
            )?;
            let done = if left == 0 {
                // No session until new codes are saved; the mailbox waiting for
                // this sign-in follows its new end.
                let until = now + ts::PENDING_SET_UP_SECONDS;
                if !store::advance_pending_sign_in(
                    &tx,
                    &hash,
                    PendingStage::Code,
                    PendingStage::Codes,
                    SecondStep::RecoveryCode,
                    Some(CodesReason::NoneLeft),
                    until,
                )? {
                    // Not reached after `completion_refused`; rolled back, so
                    // the recovery code is not used up.
                    return Ok(Err(CodeFailure::Refused(AppError::wrong_step(), false)));
                }
                st.deferred_mailboxes().extend(&hash, until);
                None
            } else {
                match complete_in(
                    &tx,
                    st.keys(),
                    &pending,
                    &hash,
                    SecondStep::RecoveryCode,
                    false,
                    &ip_for_tx,
                    replaces.as_ref(),
                    now,
                )? {
                    Ok(done) => Some(done),
                    // Not reached after `completion_refused`; rolled back.
                    Err(e) => return Ok(Err(CodeFailure::Refused(e, true))),
                }
            };
            tx.commit()?;
            Ok(Ok((left, done)))
        })
        .await?;
    let (left, done) = match result {
        Ok(r) => r,
        Err(CodeFailure::Refused(e, ended)) => {
            code_not_checked(&state, &attempt, now);
            if ended {
                state.deferred_mailboxes().forget(&hash);
            }
            return Err(e);
        }
        Err(CodeFailure::Code(_)) => {
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            return Err(AppError::invalid_code());
        }
    };
    code_accepted(&state, &attempt, now);
    match done {
        Some(done) => {
            let cookies = completed_cookies(&state, &done);
            add_deferred_mailbox(&state, &p, &hash, now).await;
            Ok((
                AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c))),
                Json(RecoveryCodeSignInResponse {
                    recovery_codes_left: left,
                    session: Some(done.body),
                }),
            )
                .into_response())
        }
        None => Ok(Json(RecoveryCodeSignInResponse {
            recovery_codes_left: left,
            session: None,
        })
        .into_response()),
    }
}

/// An empty JSON object.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyRequest {}

/// Start setting up two-step verification (stage `set_up`).
///
/// Returns a new secret to add to an authenticator app; it replaces one started
/// earlier and must be confirmed with a code before the pending sign-in ends. It
/// is shown only here and never again.
#[utoipa::path(
    post,
    path = "/auth/two-step/setup",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = EmptyRequest,
    responses(
        (status = 200, description = "The secret to add", body = TwoStepSetupResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`: not at stage `set_up`, or two-step verification was turned on meanwhile (by another sign-in or session)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn start_setup(
    State(state): State<AppState>,
    current: CurrentPending,
    ApiJson(_empty): ApiJson<EmptyRequest>,
) -> ApiResult<Json<TwoStepSetupResponse>> {
    let now = state.clock().now();
    let p = current.pending;
    refuse_stage(&p, PendingStage::SetUp)?;
    let st = state.clone();
    let hash = current.token_hash;
    let body = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // The stage again, inside the transaction, and nothing to set up if
            // two-step verification was turned on meanwhile (by another sign-in
            // or session): a pending sign-in never replaces an authenticator.
            let fresh = store::live_pending_sign_in(&tx, &hash, now)?;
            if fresh.is_none_or(|f| f.stage != PendingStage::SetUp)
                || store::two_step_on(&tx, p.user.id)?
            {
                return Ok(None);
            }
            let out = start_set_up_in(&tx, st.keys(), &p.user, &hash, now, p.expires_at)?;
            tx.commit()?;
            Ok(Some(out))
        })
        .await?;
    body.map(Json).ok_or_else(AppError::wrong_step)
}

/// The code that confirms a new authenticator app.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmSetupRequest {
    /// Six digits from the app.
    #[schema(value_type = String, write_only, example = "123456")]
    pub code: SecretString,
}

/// Confirm the new authenticator app with a code (stage `set_up`).
///
/// Turns two-step verification on and returns the recovery codes (shown only
/// here). The pending sign-in moves to stage `codes`; finish it once they are
/// saved. Wrong codes count towards the lock. Turning it on ends the person's
/// other sessions and other pending sign-ins and forgets their trusted browsers.
#[utoipa::path(
    post,
    path = "/auth/two-step/setup/confirm",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = ConfirmSetupRequest,
    responses(
        (status = 200, description = "Two-step verification is on; the recovery codes", body = RecoveryCodesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`: not at stage `set_up`, or no set-up started, or two-step verification was turned on meanwhile (by another sign-in or session)", body = ApiError),
        (status = 422, description = "`invalid_code`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn confirm_setup(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentPending,
    ApiJson(body): ApiJson<ConfirmSetupRequest>,
) -> ApiResult<Json<RecoveryCodesResponse>> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::SetUp)?;
    let attempt = reserve_code_attempt(&state, p.user.id, now)?;
    let st = state.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let pending = p.clone();
    let ip_for_tx = ip_text.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // The stage again, inside the transaction.
            match store::live_pending_sign_in(&tx, &hash, now)? {
                Some(fresh) if fresh.stage == PendingStage::SetUp => {}
                _ => return Ok(Err(SetUpRefused::WrongStep)),
            }
            // A single sign-on re-link that can no longer be made, or an added
            // person whose invitation claim has ended: the sign-in ends before
            // it changes anything about the person.
            if relink_gone(&tx, &pending, &hash, now)?
                || provisional_gone(&tx, &pending, &hash, now)?
            {
                tx.commit()?;
                return Ok(Err(SetUpRefused::Ended));
            }
            // Turned on meanwhile (in another sign-in or session): this pending
            // sign-in must not replace that authenticator or its codes.
            if store::two_step_on(&tx, pending.user.id)? {
                return Ok(Err(SetUpRefused::WrongStep));
            }
            let out = confirm_set_up_in(
                &tx,
                st.keys(),
                &pending.user,
                &hash,
                body.code.expose(),
                true,
                now,
            )?;
            let SetUpOutcome::Confirmed(Some(codes)) = out else {
                return Ok(Err(if matches!(out, SetUpOutcome::Wrong) {
                    SetUpRefused::WrongCode
                } else {
                    SetUpRefused::WrongStep
                }));
            };
            let until = now + ts::PENDING_SET_UP_SECONDS;
            store::advance_pending_sign_in(
                &tx,
                &hash,
                PendingStage::SetUp,
                PendingStage::Codes,
                SecondStep::Code,
                Some(CodesReason::SetUp),
                until,
            )?;
            // Every session and every other pending sign-in of the person ends:
            // none of them proved the new authenticator.
            let ended = store::delete_user_sessions_except_pending(&tx, pending.user.id, &hash)?;
            let forgotten = store::delete_user_trusted_browsers(&tx, pending.user.id)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(pending.user.id),
                    actor: &pending.user.email,
                    action: "two_step.turned_on",
                    client_ip: Some(&ip_for_tx),
                    details: serde_json::json!({
                        "atSignIn": true,
                        "requiredFor": pending.required_for,
                        "sessionsEnded": ended,
                        "trustedBrowsersForgotten": forgotten,
                    }),
                },
                now,
            )?;
            tx.commit()?;
            st.deferred_mailboxes().extend(&hash, until);
            st.deferred_mailboxes()
                .forget_user(pending.user.id, Some(&hash));
            Ok(Ok(codes))
        })
        .await?;
    match outcome {
        Ok(codes) => {
            code_accepted(&state, &attempt, now);
            Ok(Json(shown(&codes)))
        }
        Err(SetUpRefused::WrongCode) => {
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            Err(AppError::invalid_code())
        }
        Err(SetUpRefused::WrongStep) => {
            code_not_checked(&state, &attempt, now);
            Err(AppError::wrong_step())
        }
        Err(SetUpRefused::Ended) => {
            code_not_checked(&state, &attempt, now);
            state.deferred_mailboxes().forget(&hash);
            Err(AppError::unauthenticated())
        }
    }
}

/// Why a new authenticator was not confirmed at sign-in.
enum SetUpRefused {
    /// The code is wrong.
    WrongCode,
    /// Not at stage `set_up`, nothing started, or turned on meanwhile.
    WrongStep,
    /// The sign-in ended (its single sign-on re-link can no longer be made).
    Ended,
}

/// Make new recovery codes (stage `codes`): replaces all of them.
#[utoipa::path(
    post,
    path = "/auth/two-step/recovery-codes",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = EmptyRequest,
    responses(
        (status = 200, description = "The new recovery codes; the old ones no longer work", body = RecoveryCodesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn new_recovery_codes(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentPending,
    ApiJson(_empty): ApiJson<EmptyRequest>,
) -> ApiResult<Json<RecoveryCodesResponse>> {
    let now = state.clock().now();
    let hash = current.token_hash;
    let p = current.pending;
    refuse_stage(&p, PendingStage::Codes)?;
    let st = state.clone();
    let ip_text = ip.to_string();
    let codes = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // A single sign-on re-link that can no longer be made ends the
            // sign-in before it replaces the person's codes.
            if relink_gone(&tx, &p, &hash, now)? {
                tx.commit()?;
                return Ok(Err(AppError::unauthenticated()));
            }
            if !store::two_step_on(&tx, p.user.id)? {
                return Ok(Err(AppError::wrong_step()));
            }
            let codes = ts::replace_recovery_codes(&tx, st.keys(), &p.user, now)?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(p.user.id),
                    actor: &p.user.email,
                    action: "two_step.recovery_codes_replaced",
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({ "atSignIn": true }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(Ok(codes))
        })
        .await?;
    // (A sign-in with a re-link is a single sign-on: no mailbox waits for it.)
    codes.map(|c| Json(shown(&c)))
}

/// Confirms the recovery codes were saved.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishRequest {
    /// Must be `true`.
    pub saved_codes: bool,
}

/// Finish the sign-in after the recovery codes were saved (stage `codes`). After
/// the last recovery code (`codesReason: none_left`), make new codes first
/// (`POST /auth/two-step/recovery-codes`); until then `409 wrong_step`.
#[utoipa::path(
    post,
    path = "/auth/two-step/finish",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = FinishRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set, pending cookie cleared", body = SessionResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`", body = ApiError),
        (status = 422, description = "`validation_failed`: `savedCodes` is not `true`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<FinishRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::Codes)?;
    if !body.saved_codes {
        let mut e = crate::settings::Errors::default();
        e.add("savedCodes", "required", "Save the recovery codes first.");
        return Err(AppError::validation(e.into_vec()));
    }
    let st = state.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let pending = p.clone();
    let replaces = replaced_session(&state, &headers);
    let done = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // After the last recovery code, new codes must be made first; so
            // after a key turned two-step verification on (passkeys.html,
            // D9, D30), where none were made yet.
            if store::recovery_codes_left(&tx, pending.user.id)? == 0 {
                return Ok(Err((AppError::wrong_step(), false)));
            }
            // An added person whose invitation claim has ended (cancelled,
            // withdrawn, or past its expiry plus `store::CLAIM_GRACE_SECONDS`):
            // the sign-in ends and the provisional person goes.
            if provisional_gone(&tx, &pending, &hash, now)? {
                tx.commit()?;
                return Ok(Err((AppError::unauthenticated(), true)));
            }
            let done = complete_in(
                &tx,
                st.keys(),
                &pending,
                &hash,
                pending.second_step,
                false,
                &ip_text,
                replaces.as_ref(),
                now,
            )?;
            tx.commit()?;
            Ok(done.map_err(|e| (e, true)))
        })
        .await?;
    let done = match done {
        Ok(done) => done,
        Err((e, ended)) => {
            // The pending sign-in ended without a session: so does its mailbox.
            if ended {
                state.deferred_mailboxes().forget(&hash);
            }
            return Err(e);
        }
    };
    let cookies = completed_cookies(&state, &done);
    add_deferred_mailbox(&state, &p, &hash, now).await;
    Ok((
        AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c))),
        Json(done.body),
    )
        .into_response())
}

/// Cancel the pending sign-in ("Sign Out").
#[utoipa::path(
    post,
    path = "/auth/two-step/cancel",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    responses(
        (status = 204, description = "Ended; cookie cleared"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn cancel(State(state): State<AppState>, current: CurrentPending) -> ApiResult<Response> {
    let hash = current.token_hash;
    let now = state.clock().now();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            store::delete_pending_sign_in(&tx, &hash)?;
            // An added person whose first sign-in this was is not kept: the
            // invitation is usable again.
            store::delete_orphan_provisional_people(&tx, now)?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    state.deferred_mailboxes().forget(&hash);
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, clear_cookie(pending_cookie(&state)))],
    )
        .into_response())
}
