//! Passkeys and security keys (design/mockups/passkeys.html, D1 to D33).
//!
//! # The rule underneath
//!
//! Every key has a root, stored with it: a key that signs in is rooted in the
//! WeMailIt password (`root_method = local_accounts`, `key_use = sign_in`);
//! every other key is second step only (no root, `key_use = second_step`). A
//! passkey session is recorded under its root method (`method =
//! local_accounts`, `first_step = passkey`, `second_step = passkey`,
//! `passkey_id`), so it opens exactly the mail a password session opens, ends
//! with the same rules, and confirms the same way (D7, D10, D22, B2).
//!
//! # Challenges (D23)
//!
//! Kept in server memory ([`Challenges`]), 32 random bytes each, under the
//! browser's own cookie `__Host-wemailit_webauthn` (`HttpOnly`, `Secure`,
//! `SameSite=Strict`; only its hash is kept). Each record carries its purpose
//! and its owner: none for sign-in, the pending sign-in for the second step and
//! for the key added at set-up (D30), the session for Confirm It Is You and
//! for adding a key. Finishing takes the record out **before** anything is
//! checked, so it is used once even when two requests race, then checks the
//! purpose, the owner, the browser cookie, and (sign-in) that the answer's user
//! handle is the key's person. A challenge lives 5 minutes. Sign-in
//! challenges (anyone may ask) and owned ones (second step, set-up, confirm,
//! add a key) are kept apart, so one kind can never crowd out the other: for
//! each kind at most [`MAX_WAITING_PER_ADDRESS`] wait per client address (a
//! newer one drops the oldest of that kind) and [`MAX_CHALLENGES`] in all. An
//! expired, evicted or unknown
//! challenge is `409 challenge_expired`, never a failed sign-in (D17).
//!
//! # Refusals (D18, D31)
//!
//! A refused passkey sign-in is the uniform `401 invalid_credentials`; a
//! refused key elsewhere is `422 key_refused`. The reason goes to the audit
//! log only (`auth.passkey_refused`, `passkey.refused`). No credential id,
//! public key or user handle is ever logged or shown in the API's own views;
//! credential ids go to the browser only inside the WebAuthn options, after the
//! person is known (D2, D8).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::collections::HashMap;
use std::sync::Mutex;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{AppendHeaders, IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn as Connection;

use super::auth::{CurrentSession, SessionResponse};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{clear_cookie, cookie, set_cookie, ApiJson, ClientIp, CookieSpec};
use super::two_step::{
    code_accepted, code_not_checked, code_refused, complete_in, completed_cookies,
    completion_refused, provisional_gone, refuse_stage, relink_gone, replaced_session,
    reserve_code_attempt, CurrentPending, FirstStepDone, Opened,
};
use crate::crypto::{b64url, hash_token, random_bytes, Token};
use crate::settings::Errors;
use crate::store::passkeys::{self as pk, KeyUse, Passkey};
use crate::store::{self, CodesReason, NewAudit, PendingStage, SecondStep, SessionKind, User};
use crate::throttle::Scope;
use crate::webauthn::{self, Algorithm, CounterCheck, RelyingParty, StoredKey, CHALLENGE_BYTES};
use crate::AppState;

/// How long a challenge lives: 5 minutes (D17).
pub const CHALLENGE_SECONDS: i64 = 300;
/// Most challenges of one kind (sign-in, or owned) waiting per client
/// address; a newer one drops the oldest of that kind (D17).
pub const MAX_WAITING_PER_ADDRESS: usize = 50;
/// Most challenges of one kind (sign-in, or owned) waiting in all (D23, L7).
pub const MAX_CHALLENGES: usize = 10_000;
/// The relying party name shown by the browser.
pub const RP_NAME: &str = "WeMailIt";
/// How long after a password change the key review is offered (D28).
pub const PASSWORD_REVIEW_SECONDS: i64 = 15 * 60;
/// Longest reason an administrator gives for removing someone's key.
pub const REMOVE_REASON_MAX: usize = 200;

/// The relying party of this server: the exact host of `WEMAILIT_PUBLIC_URL`
/// and its whole origin, only when it is `https` (or `http://localhost` for
/// development; D3). `None`: passkeys do not work here.
pub fn relying_party(state: &AppState) -> Option<RelyingParty> {
    state
        .public_origin()
        .and_then(RelyingParty::from_public_origin)
}

/// The challenge cookie's attributes (D23).
pub fn challenge_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_webauthn"
        } else {
            "wemailit_webauthn"
        },
        same_site: "Strict",
        secure: state.secure_cookies(),
    }
}

// ---------------------------------------------------------------------------
// Challenges in memory
// ---------------------------------------------------------------------------

/// What a challenge is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Sign in with a passkey (no owner).
    SignIn,
    /// The second step of a pending sign-in.
    SecondStep,
    /// The one key added at a pending sign-in's set-up stage (D30).
    SetUpKey,
    /// Confirm It Is You in a session (D14).
    Confirm,
    /// Add a key in a session (D29).
    Register,
}

/// A key being added: decided when the registration started.
#[derive(Debug, Clone)]
struct Intent {
    key_use: KeyUse,
    added_by_method: String,
    name: String,
    replaces: Option<i64>,
}

#[derive(Debug, Clone)]
struct Record {
    purpose: Purpose,
    /// The pending sign-in's or session's token hash, and the person.
    owner: Option<([u8; 32], i64)>,
    /// Hash of the browser's challenge cookie.
    browser: [u8; 32],
    /// The client address's throttle key.
    address: String,
    expires_at: i64,
    seq: u64,
    intent: Option<Intent>,
}

/// Challenges waiting for their answer (see the module docs).
#[derive(Default)]
pub struct Challenges {
    map: Mutex<(HashMap<[u8; CHALLENGE_BYTES], Record>, u64)>,
}

impl std::fmt::Debug for Challenges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Challenges")
    }
}

impl Challenges {
    fn lock(&self) -> std::sync::MutexGuard<'_, (HashMap<[u8; CHALLENGE_BYTES], Record>, u64)> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stores a new challenge. `None` when the server-wide cap is reached.
    fn issue(
        &self,
        purpose: Purpose,
        owner: Option<([u8; 32], i64)>,
        browser: [u8; 32],
        address: String,
        intent: Option<Intent>,
        now: i64,
    ) -> anyhow::Result<Option<[u8; CHALLENGE_BYTES]>> {
        let challenge = random_bytes::<CHALLENGE_BYTES>()?;
        let mut guard = self.lock();
        let (map, seq) = &mut *guard;
        map.retain(|_, r| r.expires_at > now);
        // L7: sign-in challenges and owned ones are counted apart, and a
        // request only ever drops a challenge of its own kind.
        let sign_in = purpose == Purpose::SignIn;
        let same_kind = |r: &Record| (r.purpose == Purpose::SignIn) == sign_in;
        // At most 50 of a kind per address: the oldest of that address and
        // kind goes.
        let mine: Vec<([u8; CHALLENGE_BYTES], u64)> = map
            .iter()
            .filter(|(_, r)| same_kind(r) && r.address == address)
            .map(|(k, r)| (*k, r.seq))
            .collect();
        if mine.len() >= MAX_WAITING_PER_ADDRESS {
            if let Some((oldest, _)) = mine.iter().min_by_key(|(_, s)| *s) {
                map.remove(oldest);
            }
        }
        if map.values().filter(|r| same_kind(r)).count() >= MAX_CHALLENGES {
            return Ok(None);
        }
        *seq += 1;
        map.insert(
            challenge,
            Record {
                purpose,
                owner,
                browser,
                address,
                expires_at: now + CHALLENGE_SECONDS,
                seq: *seq,
                intent,
            },
        );
        Ok(Some(challenge))
    }

    /// Takes a challenge out (used once), if it has not expired.
    fn take(&self, challenge: &[u8; CHALLENGE_BYTES], now: i64) -> Option<Record> {
        self.lock()
            .0
            .remove(challenge)
            .filter(|r| r.expires_at > now)
    }

    /// How many are waiting (tests and diagnostics).
    pub fn len(&self) -> usize {
        self.lock().0.len()
    }

    /// Whether none is waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The browser's challenge cookie: the one it has, or a new one. Either way
/// it is sent again with a fresh `Max-Age`, so it lives as long as the newest
/// challenge (L6): an open page that asks again later can still answer.
fn browser_token(
    state: &AppState,
    headers: &HeaderMap,
) -> anyhow::Result<([u8; 32], Option<HeaderValue>)> {
    let kept = cookie(headers, challenge_cookie(state).name).filter(|t| {
        t.len() == 43
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    });
    if let Some(t) = kept {
        return Ok((
            hash_token(&t),
            Some(set_cookie(challenge_cookie(state), &t, CHALLENGE_SECONDS)),
        ));
    }
    let t = Token::generate()?;
    Ok((
        t.hash,
        Some(set_cookie(
            challenge_cookie(state),
            &t.value,
            CHALLENGE_SECONDS,
        )),
    ))
}

/// Takes the challenge an answer names, if this browser asked for it with
/// this purpose. `None`: `409 challenge_expired`.
fn take_challenge(
    state: &AppState,
    headers: &HeaderMap,
    client_data_json: &[u8],
    purpose: Purpose,
    now: i64,
) -> Option<([u8; CHALLENGE_BYTES], Record)> {
    let challenge = webauthn::challenge_of(client_data_json)?;
    // Taken out before anything else is checked (D23).
    let record = state.passkey_challenges().take(&challenge, now)?;
    let browser = cookie(headers, challenge_cookie(state).name).map(|t| hash_token(&t))?;
    (record.purpose == purpose && crate::crypto::ct_eq(&record.browser, &browser))
        .then_some((challenge, record))
}

// ---------------------------------------------------------------------------
// WebAuthn JSON (PublicKeyCredential.toJSON())
// ---------------------------------------------------------------------------

/// The browser's answer to `navigator.credentials.get()`, as
/// `PublicKeyCredential.toJSON()` gives it. Binary fields are base64url.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssertionCredential {
    /// The credential id.
    pub id: String,
    /// The credential id again (must equal `id`).
    #[serde(default)]
    pub raw_id: Option<String>,
    /// Always `public-key`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The authenticator's answer.
    pub response: AssertionResponse,
    /// Ignored.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub authenticator_attachment: Option<serde_json::Value>,
    /// Ignored.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub client_extension_results: Option<serde_json::Value>,
}

/// `AuthenticatorAssertionResponse`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssertionResponse {
    /// `clientDataJSON`.
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    /// `authenticatorData`.
    pub authenticator_data: String,
    /// `signature`.
    pub signature: String,
    /// `userHandle` (needed for signing in).
    #[serde(default)]
    pub user_handle: Option<String>,
}

/// The browser's answer to `navigator.credentials.create()`, as
/// `PublicKeyCredential.toJSON()` gives it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistrationCredential {
    /// The credential id.
    pub id: String,
    /// The credential id again (must equal `id`).
    #[serde(default)]
    pub raw_id: Option<String>,
    /// Always `public-key`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The authenticator's answer.
    pub response: AttestationResponse,
    /// Ignored.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub authenticator_attachment: Option<serde_json::Value>,
    /// `credProps.rk` is kept as the display-only "discoverable" answer.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub client_extension_results: Option<serde_json::Value>,
}

/// `AuthenticatorAttestationResponse`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttestationResponse {
    /// `clientDataJSON`.
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    /// `attestationObject` (attestation `none`; a statement is not checked).
    pub attestation_object: String,
    /// Transport hints, kept for the next `allowCredentials`.
    #[serde(default)]
    pub transports: Option<Vec<String>>,
    /// Ignored (the key is read from `attestationObject`).
    #[serde(default)]
    pub public_key: Option<String>,
    /// Ignored.
    #[serde(default)]
    pub public_key_algorithm: Option<i64>,
    /// Ignored (read from `attestationObject`).
    #[serde(default)]
    pub authenticator_data: Option<String>,
}

/// A credential descriptor for `allowCredentials` / `excludeCredentials`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CredentialDescriptor {
    /// Always `public-key`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The credential id (base64url).
    pub id: String,
    /// Transport hints.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transports: Vec<String>,
}

/// `PublicKeyCredentialRequestOptionsJSON`, for
/// `PublicKeyCredential.parseRequestOptionsFromJSON()`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestOptions {
    /// 32 random bytes, base64url; used once, for 5 minutes.
    pub challenge: String,
    /// Milliseconds.
    pub timeout: i64,
    /// The relying party id (the exact host of the public URL).
    pub rp_id: String,
    /// Empty for signing in (discoverable passkeys, D2); the person's usable
    /// keys otherwise.
    pub allow_credentials: Vec<CredentialDescriptor>,
    /// Always `required` (D5).
    pub user_verification: String,
}

/// The relying party.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RpEntity {
    /// The exact host of the public URL.
    pub id: String,
    /// `WeMailIt`.
    pub name: String,
}

/// The person, as the authenticator stores it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserEntity {
    /// The user handle: 32 random bytes, base64url (never the id or the
    /// address).
    pub id: String,
    /// The email address.
    pub name: String,
    /// The full name.
    pub display_name: String,
}

/// One allowed algorithm.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PubKeyCredParam {
    /// Always `public-key`.
    #[serde(rename = "type")]
    pub kind: String,
    /// COSE algorithm: -7 (`ES256`), -8 (`EdDSA`), -257 (`RS256`).
    pub alg: i64,
}

/// `authenticatorSelection`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatorSelection {
    /// `required` for a key that signs in, `discouraged` for a second-step key.
    pub resident_key: String,
    /// Same as `residentKey == required`.
    pub require_resident_key: bool,
    /// Always `required` (D5).
    pub user_verification: String,
}

/// `PublicKeyCredentialCreationOptionsJSON`, for
/// `PublicKeyCredential.parseCreationOptionsFromJSON()`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreationOptions {
    /// The relying party.
    pub rp: RpEntity,
    /// The person.
    pub user: UserEntity,
    /// 32 random bytes, base64url; used once, for 5 minutes.
    pub challenge: String,
    /// `ES256`, `EdDSA`, `RS256`.
    pub pub_key_cred_params: Vec<PubKeyCredParam>,
    /// Milliseconds.
    pub timeout: i64,
    /// The person's keys (removed ones too), so the same key is not added twice.
    pub exclude_credentials: Vec<CredentialDescriptor>,
    /// What kind of key.
    pub authenticator_selection: AuthenticatorSelection,
    /// Always `none` (D6).
    pub attestation: String,
    /// `{"credProps": true}`.
    #[schema(value_type = Object)]
    pub extensions: serde_json::Value,
}

fn descriptor(k: &Passkey) -> CredentialDescriptor {
    CredentialDescriptor {
        kind: "public-key".to_owned(),
        id: b64url(&k.credential_id),
        transports: k
            .transports
            .split(',')
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

fn request_options(
    rp: &RelyingParty,
    challenge: &[u8],
    allow: Vec<CredentialDescriptor>,
) -> RequestOptions {
    RequestOptions {
        challenge: b64url(challenge),
        timeout: CHALLENGE_SECONDS * 1000,
        rp_id: rp.id.clone(),
        allow_credentials: allow,
        user_verification: "required".to_owned(),
    }
}

fn creation_options(
    rp: &RelyingParty,
    user: &User,
    handle: &[u8],
    challenge: &[u8],
    exclude: Vec<CredentialDescriptor>,
    key_use: KeyUse,
) -> CreationOptions {
    let resident = key_use == KeyUse::SignIn;
    CreationOptions {
        rp: RpEntity {
            id: rp.id.clone(),
            name: RP_NAME.to_owned(),
        },
        user: UserEntity {
            id: b64url(handle),
            name: user.email.clone(),
            display_name: user.name.clone(),
        },
        challenge: b64url(challenge),
        pub_key_cred_params: Algorithm::ALL
            .iter()
            .map(|a| PubKeyCredParam {
                kind: "public-key".to_owned(),
                alg: a.cose(),
            })
            .collect(),
        timeout: CHALLENGE_SECONDS * 1000,
        exclude_credentials: exclude,
        authenticator_selection: AuthenticatorSelection {
            resident_key: if resident { "required" } else { "discouraged" }.to_owned(),
            require_resident_key: resident,
            user_verification: "required".to_owned(),
        },
        attestation: "none".to_owned(),
        extensions: serde_json::json!({ "credProps": true }),
    }
}

/// A decoded assertion.
struct Assertion {
    credential_id: Vec<u8>,
    client_data_json: Vec<u8>,
    authenticator_data: Vec<u8>,
    signature: Vec<u8>,
    user_handle: Option<Vec<u8>>,
}

fn decode_assertion(c: &AssertionCredential) -> Result<Assertion, webauthn::Refusal> {
    if c.kind != "public-key" || c.raw_id.as_ref().is_some_and(|r| *r != c.id) {
        return Err(webauthn::Refusal::Malformed);
    }
    let credential_id = webauthn::b64url_decode(&c.id)?;
    if !(webauthn::MIN_CREDENTIAL_ID..=webauthn::MAX_CREDENTIAL_ID).contains(&credential_id.len()) {
        return Err(webauthn::Refusal::CredentialIdSize);
    }
    let client_data_json = webauthn::b64url_decode(&c.response.client_data_json)?;
    if client_data_json.len() > webauthn::MAX_CLIENT_DATA {
        return Err(webauthn::Refusal::TooLarge);
    }
    Ok(Assertion {
        credential_id,
        client_data_json,
        authenticator_data: webauthn::b64url_decode(&c.response.authenticator_data)?,
        signature: webauthn::b64url_decode(&c.response.signature)?,
        user_handle: c
            .response
            .user_handle
            .as_deref()
            .filter(|h| !h.is_empty())
            .map(webauthn::b64url_decode)
            .transpose()?,
    })
}

fn client_data_of(c: &AssertionCredential) -> Option<Vec<u8>> {
    webauthn::b64url_decode(&c.response.client_data_json)
        .ok()
        .filter(|d| d.len() <= webauthn::MAX_CLIENT_DATA)
}

fn registration_client_data(c: &RegistrationCredential) -> Option<Vec<u8>> {
    webauthn::b64url_decode(&c.response.client_data_json)
        .ok()
        .filter(|d| d.len() <= webauthn::MAX_CLIENT_DATA)
}

/// Checks a registration answer against its challenge. On success: the new
/// key, its transports and the display-only discoverable answer.
fn check_registration(
    rp: &RelyingParty,
    challenge: &[u8; CHALLENGE_BYTES],
    c: &RegistrationCredential,
) -> Result<(webauthn::NewCredential, String, Option<bool>), webauthn::Refusal> {
    if c.kind != "public-key" || c.raw_id.as_ref().is_some_and(|r| *r != c.id) {
        return Err(webauthn::Refusal::Malformed);
    }
    let cdj = webauthn::b64url_decode(&c.response.client_data_json)?;
    let att = webauthn::b64url_decode(&c.response.attestation_object)?;
    let new = webauthn::verify_registration(rp, challenge, &cdj, &att)?;
    if webauthn::b64url_decode(&c.id)? != new.credential_id {
        return Err(webauthn::Refusal::Malformed);
    }
    let transports = c
        .response
        .transports
        .iter()
        .flatten()
        .filter(|t| {
            matches!(
                t.as_str(),
                "usb" | "nfc" | "ble" | "internal" | "hybrid" | "smart-card"
            )
        })
        .take(6)
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    let discoverable = c
        .client_extension_results
        .as_ref()
        .and_then(|v| v.get("credProps"))
        .and_then(|v| v.get("rk"))
        .and_then(serde_json::Value::as_bool);
    Ok((new, transports, discoverable))
}

// ---------------------------------------------------------------------------
// Checks shared by every use of a key (D31)
// ---------------------------------------------------------------------------

/// Why a key is refused (audit log only).
type Reason = &'static str;

/// What the key is being used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Signing in: the root checks apply.
    SignIn,
    /// The second step, or Confirm It Is You.
    SecondStep,
}

/// Checks the key's state and the switches for `use_` (inside the
/// transaction that will act on it), then the signature and the counter (D16).
/// On success the use is recorded (guarded counter write).
#[allow(clippy::too_many_arguments)]
fn check_key_in(
    conn: &Connection,
    rp: &RelyingParty,
    challenge: &[u8; CHALLENGE_BYTES],
    a: &Assertion,
    key: &Passkey,
    counter_before: i64,
    use_: Use,
    now: i64,
) -> anyhow::Result<Result<(), Reason>> {
    let settings = pk::settings(conn)?;
    if key.removed_at.is_some() {
        return Ok(Err("removed"));
    }
    if key.paused.is_some() {
        return Ok(Err("paused"));
    }
    if key.rp_id != rp.id {
        return Ok(Err("old_address"));
    }
    match use_ {
        Use::SignIn if !settings.sign_in => return Ok(Err("passkey_sign_in_off")),
        Use::SecondStep if !settings.second_step => return Ok(Err("security_keys_off")),
        _ => {}
    }
    let verified = match webauthn::verify_assertion(
        rp,
        challenge,
        StoredKey {
            public_key: &key.public_key,
            algorithm: key.algorithm,
        },
        &a.client_data_json,
        &a.authenticator_data,
        &a.signature,
    ) {
        Ok(v) => v,
        Err(r) => return Ok(Err(r.reason())),
    };
    // WebAuthn Level 3, 7.2: the backup-eligible flag never changes for a
    // credential; an answer that says otherwise is refused (L8).
    if verified.backup_eligible != key.backup_eligible {
        return Ok(Err(webauthn::Refusal::BadBackupFlags.reason()));
    }
    match webauthn::check_counter(counter_before, verified.sign_count) {
        CounterCheck::Regressed => {
            // D16: refuse, pause (kept, Remove only), audit, end its sessions
            // and forget the person's trusted browsers (M2). Two-step
            // verification stays on (D9).
            pk::pause_for_counter(conn, key.id, now)?;
            let ended = pk::end_sessions_of(conn, &[key.id])?;
            let forgotten = pk::forget_trusted_browsers_of(conn, &[key.id])?;
            let email = store::user_by_id(conn, key.user_id)?.map(|u| u.email);
            store::audit(
                conn,
                &NewAudit {
                    actor_user_id: Some(key.user_id),
                    actor: email.as_deref().unwrap_or("unknown"),
                    action: "passkey.counter_regressed",
                    client_ip: None,
                    details: serde_json::json!({
                        "keyId": key.public_id,
                        "sessionsEnded": ended,
                        "trustedBrowsersForgotten": forgotten,
                    }),
                },
                now,
            )?;
            Ok(Err("counter_regressed"))
        }
        CounterCheck::Accepted(n) => {
            // Guarded: a higher counter written by another answer a moment
            // ago (two tabs) is not a regression of this one.
            pk::record_use(conn, key.id, n, verified.backup_state, now)?;
            Ok(Ok(()))
        }
    }
}

/// The person's state that refuses every use of their keys (D31): blocked or
/// (for signing in) provisional.
fn person_refused(user: &User, wanted: Use) -> Option<Reason> {
    if user.disabled {
        Some("blocked")
    } else if wanted == Use::SignIn && user.provisional {
        Some("provisional")
    } else {
        None
    }
}

/// The root checks for signing in only (D11, D12, D13, D33; N1, N4).
fn root_refused(conn: &Connection, user: &User, key: &Passkey) -> anyhow::Result<Option<Reason>> {
    if key.key_use != KeyUse::SignIn || key.root_method.as_deref() != Some(pk::ROOT_LOCAL_ACCOUNTS)
    {
        return Ok(Some(if user.role == store::Role::Administrator {
            "administrator_root"
        } else {
            "second_step_key"
        }));
    }
    if !store::sign_in(conn)?.is_some_and(|s| s.local.enabled) {
        return Ok(Some("local_accounts_off"));
    }
    if store::password_facts(conn, user.id)?.0.is_none() {
        return Ok(Some("no_password"));
    }
    Ok(None)
}

fn audit(
    conn: &Connection,
    user: Option<&User>,
    action: &str,
    ip: &str,
    details: serde_json::Value,
    now: i64,
) -> anyhow::Result<()> {
    store::audit(
        conn,
        &NewAudit {
            actor_user_id: user.map(|u| u.id),
            actor: user.map_or("unknown", |u| u.email.as_str()),
            action,
            client_ip: Some(ip),
            details,
        },
        now,
    )
}

fn available(rp: Option<RelyingParty>) -> ApiResult<RelyingParty> {
    rp.ok_or_else(AppError::passkeys_unavailable)
}

fn with_cookie<T: Serialize>(body: T, cookie: Option<HeaderValue>) -> Response {
    let cookies: Vec<(header::HeaderName, HeaderValue)> = cookie
        .into_iter()
        .map(|c| (header::SET_COOKIE, c))
        .collect();
    (AppendHeaders(cookies), Json(body)).into_response()
}

fn not_found() -> AppError {
    AppError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "No such key.")
}

fn conflict(message: &str) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

/// The recovery sign-in is for getting back in: it cannot add, rename or
/// remove its own keys (the review after a password change included), or
/// change the passkey switches (design: "Not from the recovery sign-in").
/// Turning two-step off with `alsoRemovePasskeys` (`account.rs`) refuses it
/// too. Reading and removing another person's keys are allowed from it (an
/// administrator can always recover another person's account; owner's
/// decision, 2026-12-05), see [`admin_person_keys`] and [`admin_remove`].
fn refuse_recovery(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "The recovery sign-in cannot change passkeys or security keys. Sign in normally to do this.",
        ));
    }
    Ok(())
}

/// The key's name: trimmed, 1 to 64 characters, one line.
fn valid_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    let n = name.chars().count();
    if n == 0 || n > pk::MAX_NAME_CHARS || name.chars().any(char::is_control) {
        let mut e = Errors::default();
        e.add("name", "invalid", "Use 1 to 64 characters on one line.");
        return Err(AppError::validation(e.into_vec()));
    }
    Ok(name.to_owned())
}

fn limit_person(state: &AppState, user_id: i64, now: i64) -> ApiResult<()> {
    let t = state.throttle();
    t.hit(
        Scope::PasskeyRequests,
        &user_id.to_string(),
        t.policies.passkey_requests,
        now,
    )
    .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))
}

fn limit_address(state: &AppState, ip: std::net::IpAddr, now: i64) -> ApiResult<()> {
    let t = state.throttle();
    t.hit_ip(
        Scope::PasskeyChallengeIp,
        ip,
        t.policies.passkey_challenges_ip,
        now,
    )
    .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))
}

fn busy() -> AppError {
    AppError::rate_limited(CHALLENGE_SECONDS)
}

// ---------------------------------------------------------------------------
// Sign in with a passkey (public)
// ---------------------------------------------------------------------------

/// An empty JSON object.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyBody {}

/// Start signing in with a passkey: the button, or the browser's autofill
/// list on the email field (conditional mediation; D2, D17).
///
/// Returns the options for `navigator.credentials.get()`, with no keys listed
/// (discoverable passkeys) and the challenge cookie. Challenges have their own
/// limit per client address (60 a minute, 50 waiting). Nothing here tells
/// whether an address has passkeys.
#[utoipa::path(
    post,
    path = "/auth/passkey/begin",
    tag = "auth",
    request_body = EmptyBody,
    responses(
        (status = 200, description = "The options; the challenge cookie is set", body = RequestOptions),
        (status = 403, description = "`csrf_rejected`: a cross-site request", body = ApiError),
        (status = 409, description = "`passkeys_unavailable`: the public URL is not https, Local Accounts is off, or passkey sign-in is off", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn sign_in_begin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(_empty): ApiJson<EmptyBody>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let rp = available(relying_party(&state))?;
    let on = state
        .db()
        .call(|c| {
            Ok(pk::settings(c)?.sign_in && store::sign_in(c)?.is_some_and(|s| s.local.enabled))
        })
        .await?;
    if !on {
        return Err(AppError::passkeys_unavailable());
    }
    limit_address(&state, ip, now)?;
    let (browser, set) = browser_token(&state, &headers)?;
    let challenge = state
        .passkey_challenges()
        .issue(
            Purpose::SignIn,
            None,
            browser,
            crate::net::throttle_key(ip),
            None,
            now,
        )?
        .ok_or_else(busy)?;
    Ok(with_cookie(
        request_options(&rp, &challenge, Vec::new()),
        set,
    ))
}

/// A passkey's answer.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeySignInRequest {
    /// `PublicKeyCredential.toJSON()` of the answer.
    pub credential: AssertionCredential,
}

/// Why a passkey sign-in did not open anything.
enum SignInFailure {
    /// Refused (uniform 401), with the reason for the audit log.
    Refused,
}

/// Finish signing in with a passkey.
///
/// Opens a session recorded under the passkey's root (`method:
/// local_accounts`, second step `passkey`; D7), or `202` with a pending
/// sign-in at stage `codes` when two-step verification must be turned on
/// first (D9). Every refusal is the same `401 invalid_credentials` (D18) and
/// counts as a failed sign-in for the client address; an expired or unknown
/// challenge is `409 challenge_expired` and counts for nothing (D17).
#[utoipa::path(
    post,
    path = "/auth/passkey/finish",
    tag = "auth",
    request_body = PasskeySignInRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionResponse),
        (status = 202, description = "Two-step verification was turned on: save the recovery codes first (pending sign-in cookie set)", body = super::two_step::PendingSignInResponse),
        (status = 401, description = "`invalid_credentials`, whatever the reason", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`challenge_expired` (fetch a new one) or `passkeys_unavailable`", body = ApiError),
        (status = 429, description = "`rate_limited`: too many failed sign-ins from this address", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: every check of D31, then the session
pub async fn sign_in_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    ApiJson(body): ApiJson<PasskeySignInRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let rp = available(relying_party(&state))?;
    let throttle = state.throttle();
    let limit = throttle.policies.login_ip_failures;
    let reserved = throttle
        .reserve_ip(Scope::LoginIpFailures, ip, limit, now)
        .map_err(|crate::throttle::RetryAfter(s)| AppError::rate_limited(s))?;
    let give_back = || throttle.release_ip(Scope::LoginIpFailures, ip, limit, reserved, now);
    let ip_text = ip.to_string();
    let Some(cdj) = client_data_of(&body.credential) else {
        return refused_sign_in(&state, None, "malformed", &ip_text, now).await;
    };
    let Some((challenge, _record)) = take_challenge(&state, &headers, &cdj, Purpose::SignIn, now)
    else {
        give_back();
        return Err(AppError::challenge_expired());
    };
    let assertion = match decode_assertion(&body.credential) {
        Ok(a) => a,
        Err(r) => return refused_sign_in(&state, None, r.reason(), &ip_text, now).await,
    };
    // The counter as it was before this answer (D16: the write is guarded).
    let cred = assertion.credential_id.clone();
    let before = state
        .db()
        .call(move |c| Ok(pk::by_credential_id(c, &cred)?.map(|(k, _)| k.sign_count)))
        .await?;
    let first = FirstStepDone::from_request(
        &state,
        &headers,
        SessionKind::Standard,
        store::SESSION_METHOD_LOCAL,
        None,
        ip_text.clone(),
    );
    let st = state.clone();
    let ip_for_tx = ip_text.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some((key, handle)) = pk::by_credential_id(&tx, &assertion.credential_id)? else {
                audit(
                    &tx,
                    None,
                    "auth.passkey_refused",
                    &ip_for_tx,
                    serde_json::json!({ "reason": "unknown_key" }),
                    now,
                )?;
                tx.commit()?;
                return Ok(Err(SignInFailure::Refused));
            };
            let Some(user) = store::user_by_id(&tx, key.user_id)? else {
                return Ok(Err(SignInFailure::Refused));
            };
            let refuse = |tx: &Connection, reason: Reason| -> anyhow::Result<()> {
                audit(
                    tx,
                    Some(&user),
                    "auth.passkey_refused",
                    &ip_for_tx,
                    serde_json::json!({ "reason": reason, "keyId": key.public_id }),
                    now,
                )
            };
            // D23: the answer's user handle must be the key's person's.
            let handle_ok = assertion
                .user_handle
                .as_deref()
                .is_some_and(|h| crate::crypto::ct_eq(h, &handle));
            let early = if !handle_ok {
                Some("user_handle")
            } else if let Some(r) = person_refused(&user, Use::SignIn) {
                Some(r)
            } else {
                root_refused(&tx, &user, &key)?
            };
            if let Some(reason) = early {
                refuse(&tx, reason)?;
                tx.commit()?;
                return Ok(Err(SignInFailure::Refused));
            }
            if let Err(reason) = check_key_in(
                &tx,
                &rp,
                &challenge,
                &assertion,
                &key,
                before.unwrap_or(key.sign_count),
                Use::SignIn,
                now,
            )? {
                refuse(&tx, reason)?;
                tx.commit()?;
                return Ok(Err(SignInFailure::Refused));
            }
            let opened = super::two_step::open_after_first_step(
                &tx,
                st.keys(),
                &user,
                &first.with_passkey(key.id),
                serde_json::json!({
                    "method": super::auth::SessionMethod::LocalAccounts,
                    "firstStep": pk::first_step::PASSKEY,
                    "keyId": key.public_id,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok((opened, user.id)))
        })
        .await?;
    match outcome {
        Ok((opened, user_id)) => {
            give_back();
            if let Opened::Pending { .. } = &opened {
                // Turning two-step on ended their other pending sign-ins.
                state.deferred_mailboxes().forget_user(user_id, None);
            }
            Ok(super::two_step::opened_response(
                &state,
                opened,
                vec![clear_cookie(challenge_cookie(&state))],
            ))
        }
        Err(SignInFailure::Refused) => Err(AppError::invalid_credentials()),
    }
}

/// A refused sign-in before the database was asked: audited, uniform 401.
async fn refused_sign_in(
    state: &AppState,
    user: Option<User>,
    reason: Reason,
    ip_text: &str,
    now: i64,
) -> ApiResult<Response> {
    let ip = ip_text.to_owned();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            audit(
                &tx,
                user.as_ref(),
                "auth.passkey_refused",
                &ip,
                serde_json::json!({ "reason": reason }),
                now,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Err(AppError::invalid_credentials())
}

// ---------------------------------------------------------------------------
// The second step at a pending sign-in
// ---------------------------------------------------------------------------

/// Start the second step with a security key (stage `code`; D8).
///
/// Lists only this person's usable keys, only after the first step.
#[utoipa::path(
    post,
    path = "/auth/two-step/security-key/begin",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = EmptyBody,
    responses(
        (status = 200, description = "The options; the challenge cookie is set", body = RequestOptions),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`, or `passkeys_unavailable`: no usable key, or keys as a second step are off", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn second_step_begin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(_empty): ApiJson<EmptyBody>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::Code)?;
    let rp = available(relying_party(&state))?;
    let rp_id = rp.id.clone();
    let uid = p.user.id;
    let keys = state
        .db()
        .call(move |c| {
            if !pk::settings(c)?.second_step {
                return Ok(Vec::new());
            }
            Ok(pk::of_person(c, uid)?
                .into_iter()
                .filter(|k| k.usable_for(Some(&rp_id)))
                .collect::<Vec<_>>())
        })
        .await?;
    if keys.is_empty() {
        return Err(AppError::passkeys_unavailable());
    }
    limit_address(&state, ip, now)?;
    let (browser, set) = browser_token(&state, &headers)?;
    let challenge = state
        .passkey_challenges()
        .issue(
            Purpose::SecondStep,
            Some((current.token_hash, uid)),
            browser,
            crate::net::throttle_key(ip),
            None,
            now,
        )?
        .ok_or_else(busy)?;
    Ok(with_cookie(
        request_options(&rp, &challenge, keys.iter().map(descriptor).collect()),
        set,
    ))
}

/// A security key's answer at the second step.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecurityKeyRequest {
    /// `PublicKeyCredential.toJSON()` of the answer.
    pub credential: AssertionCredential,
    /// Trust this browser for 30 days (only honoured when offered).
    #[serde(default)]
    pub trust_browser: bool,
}

/// The answer to a security key at sign-in.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecurityKeySignInResponse {
    /// The session (cookie set), or `null` when the key turned two-step
    /// verification on: the pending sign-in moved to stage `codes` (make the
    /// recovery codes, then finish; D9).
    pub session: Option<SessionResponse>,
}

enum KeyFailure {
    Refused(Reason),
    NotChecked(AppError, bool),
}

/// What a key at the second step led to.
enum Done {
    /// The session opened.
    Session(super::two_step::Completed),
    /// Recovery codes come first (stage `codes`); `others_ended`: the
    /// person's other sessions and pending sign-ins ended (two-step was
    /// turned on just now).
    Codes { others_ended: bool },
}

/// Finish the second step with a security key (stage `code`).
///
/// Wrong keys count towards the same lock per account as wrong codes (D8).
/// Opens the session (second step `security_key`). While two-step
/// verification is off and must be on, the key turns it on instead and the
/// pending sign-in moves to stage `codes` (D9). While it is on and no
/// recovery codes exist, the pending sign-in also moves to stage `codes`
/// (reason `none_left`): new codes are saved before the session.
#[utoipa::path(
    post,
    path = "/auth/two-step/security-key/finish",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = SecurityKeyRequest,
    responses(
        (status = 200, description = "Accepted; session cookie set unless recovery codes must be saved first (`session: null`, stage `codes`)", body = SecurityKeySignInResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`, `challenge_expired` or `passkeys_unavailable`", body = ApiError),
        (status = 422, description = "`key_refused`, whatever the reason", body = ApiError),
        (status = 429, description = "`rate_limited`: locked after wrong keys or codes", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: checks first, then the key, then the session
pub async fn second_step_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<SecurityKeyRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::Code)?;
    let rp = available(relying_party(&state))?;
    let attempt = reserve_code_attempt(&state, p.user.id, now)?;
    let hash = current.token_hash;
    let taken = client_data_of(&body.credential)
        .and_then(|cdj| take_challenge(&state, &headers, &cdj, Purpose::SecondStep, now))
        .filter(|(_, r)| r.owner.is_some_and(|(h, u)| h == hash && u == p.user.id));
    let Some((challenge, _)) = taken else {
        code_not_checked(&state, &attempt, now);
        return Err(AppError::challenge_expired());
    };
    let ip_text = ip.to_string();
    let assertion = match decode_assertion(&body.credential) {
        Ok(a) => a,
        Err(r) => {
            log_key_refused(&state, &p.user, r.reason(), &ip_text, now).await?;
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            return Err(AppError::key_refused());
        }
    };
    let cred = assertion.credential_id.clone();
    let before = state
        .db()
        .call(move |c| Ok(pk::by_credential_id(c, &cred)?.map(|(k, _)| k.sign_count)))
        .await?;
    let st = state.clone();
    let pending = p.clone();
    let ip_for_tx = ip_text.clone();
    let replaces = replaced_session(&state, &headers);
    let trust = body.trust_browser;
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if let Some((e, ended)) =
                completion_refused(&tx, &pending, &hash, PendingStage::Code, now)?
            {
                tx.commit()?;
                return Ok(Err(KeyFailure::NotChecked(e, ended)));
            }
            let key = match pk::by_credential_id(&tx, &assertion.credential_id)? {
                Some((k, _)) if k.user_id == pending.user.id => k,
                Some(_) => return Ok(Err(KeyFailure::Refused("not_this_person"))),
                None => return Ok(Err(KeyFailure::Refused("unknown_key"))),
            };
            if let Some(r) = person_refused(&pending.user, Use::SecondStep) {
                return Ok(Err(KeyFailure::Refused(r)));
            }
            // N4: the second step after a proved first step never depends on
            // the root method being on (an administrator on /recovery).
            if let Err(r) = check_key_in(
                &tx,
                &rp,
                &challenge,
                &assertion,
                &key,
                before.unwrap_or(key.sign_count),
                Use::SecondStep,
                now,
            )? {
                tx.commit()?;
                return Ok(Err(KeyFailure::Refused(r)));
            }
            let on = store::two_step_on(&tx, pending.user.id)?;
            if on && store::recovery_codes_left(&tx, pending.user.id)? == 0 {
                // L5: on, but no recovery codes exist (the page that was to
                // show them was closed): new codes are made and saved before
                // the session, at every sign-in until they are.
                let until = now + crate::two_step::PENDING_SET_UP_SECONDS;
                if !store::advance_pending_sign_in(
                    &tx,
                    &hash,
                    PendingStage::Code,
                    PendingStage::Codes,
                    SecondStep::SecurityKey,
                    Some(CodesReason::NoneLeft),
                    until,
                )? {
                    return Ok(Err(KeyFailure::NotChecked(AppError::wrong_step(), false)));
                }
                store::set_pending_passkey(&tx, &hash, key.id)?;
                tx.commit()?;
                st.deferred_mailboxes().extend(&hash, until);
                return Ok(Ok(Done::Codes {
                    others_ended: false,
                }));
            }
            if on {
                let mut with_key = pending.clone();
                with_key.passkey_id = Some(key.id);
                match complete_in(
                    &tx,
                    st.keys(),
                    &with_key,
                    &hash,
                    SecondStep::SecurityKey,
                    trust,
                    &ip_for_tx,
                    replaces.as_ref(),
                    now,
                )? {
                    Ok(done) => {
                        tx.commit()?;
                        Ok(Ok(Done::Session(done)))
                    }
                    Err(e) => Ok(Err(KeyFailure::NotChecked(e, true))),
                }
            } else {
                // D9: off and required, with a usable key: the key turns it
                // on; recovery codes are made and saved before the session.
                turn_on_at_pending(
                    &tx,
                    &pending,
                    &hash,
                    PendingStage::Code,
                    key.id,
                    &ip_for_tx,
                    now,
                )?;
                tx.commit()?;
                Ok(Ok(Done::Codes { others_ended: true }))
            }
        })
        .await?;
    match result {
        Ok(Done::Session(done)) => {
            code_accepted(&state, &attempt, now);
            let mut cookies = completed_cookies(&state, &done);
            cookies.push(clear_cookie(challenge_cookie(&state)));
            super::two_step::add_deferred_mailbox(&state, &p, &hash, now).await;
            Ok((
                AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c))),
                Json(SecurityKeySignInResponse {
                    session: Some(done.body),
                }),
            )
                .into_response())
        }
        Ok(Done::Codes { others_ended }) => {
            code_accepted(&state, &attempt, now);
            if others_ended {
                state
                    .deferred_mailboxes()
                    .forget_user(p.user.id, Some(&hash));
            }
            Ok((
                [(header::SET_COOKIE, clear_cookie(challenge_cookie(&state)))],
                Json(SecurityKeySignInResponse { session: None }),
            )
                .into_response())
        }
        Err(KeyFailure::NotChecked(e, ended)) => {
            code_not_checked(&state, &attempt, now);
            if ended {
                state.deferred_mailboxes().forget(&hash);
            }
            Err(e)
        }
        Err(KeyFailure::Refused(reason)) => {
            log_key_refused(&state, &p.user, reason, &ip_text, now).await?;
            code_refused(&state, attempt, &p.user, &ip_text, now).await?;
            Err(AppError::key_refused())
        }
    }
}

/// A key turned two-step verification on at a pending sign-in (D9, D30): the
/// stored fact is set, the pending sign-in moves to stage `codes` with the
/// key as its second step, and every other session and pending sign-in of
/// the person ends (as when an app is set up at sign-in).
fn turn_on_at_pending(
    conn: &Connection,
    p: &store::PendingSignIn,
    hash: &[u8; 32],
    from: PendingStage,
    key_id: i64,
    ip: &str,
    now: i64,
) -> anyhow::Result<()> {
    pk::set_two_step_on(conn, p.user.id, now)?;
    let until = now + crate::two_step::PENDING_SET_UP_SECONDS;
    store::advance_pending_sign_in(
        conn,
        hash,
        from,
        PendingStage::Codes,
        SecondStep::SecurityKey,
        Some(CodesReason::SetUp),
        until,
    )?;
    store::set_pending_passkey(conn, hash, key_id)?;
    let ended = store::delete_user_sessions_except_pending(conn, p.user.id, hash)?;
    let forgotten = store::delete_user_trusted_browsers(conn, p.user.id)?;
    audit(
        conn,
        Some(&p.user),
        "two_step.turned_on",
        ip,
        serde_json::json!({
            "atSignIn": true,
            "with": "security_key",
            "requiredFor": p.required_for,
            "sessionsEnded": ended,
            "trustedBrowsersForgotten": forgotten,
        }),
        now,
    )
}

async fn log_key_refused(
    state: &AppState,
    user: &User,
    reason: Reason,
    ip_text: &str,
    now: i64,
) -> ApiResult<()> {
    let (u, ip) = (user.clone(), ip_text.to_owned());
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            audit(
                &tx,
                Some(&u),
                "passkey.refused",
                &ip,
                serde_json::json!({ "reason": reason }),
                now,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The first key at the set-up stage (D30)
// ---------------------------------------------------------------------------

/// The name of a key to add.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewKeyRequest {
    /// The person's name for it, 1 to 64 characters.
    pub name: String,
    /// Replace this key (`id` from `GET /account/passkeys`): it is removed
    /// when the new one is added, in the same step (D15).
    #[serde(default)]
    pub replaces: Option<String>,
}

/// Start adding one security key at the set-up stage (D30), beside setting up
/// an authenticator app.
///
/// The key is always second step only. Exactly one is added here; then the
/// pending sign-in moves to stage `codes`.
#[utoipa::path(
    post,
    path = "/auth/two-step/setup/security-key/begin",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = NewKeyRequest,
    responses(
        (status = 200, description = "The options; the challenge cookie is set", body = CreationOptions),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`, or `passkeys_unavailable`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn set_up_begin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<NewKeyRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::SetUp)?;
    let rp = available(relying_party(&state))?;
    let name = valid_name(&body.name)?;
    if body.replaces.is_some() {
        return Err(AppError::wrong_step());
    }
    let uid = p.user.id;
    let prepared = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !pk::settings(&tx)?.second_step || store::two_step_on(&tx, uid)? {
                return Ok(None);
            }
            let handle = pk::ensure_user_handle(&tx, uid, now)?;
            let exclude = all_keys(&tx, uid)?;
            tx.commit()?;
            Ok(Some((handle, exclude)))
        })
        .await?;
    let Some((handle, exclude)) = prepared else {
        return Err(AppError::wrong_step());
    };
    limit_address(&state, ip, now)?;
    let (browser, set) = browser_token(&state, &headers)?;
    let challenge = state
        .passkey_challenges()
        .issue(
            Purpose::SetUpKey,
            Some((current.token_hash, uid)),
            browser,
            crate::net::throttle_key(ip),
            Some(Intent {
                key_use: KeyUse::SecondStep,
                added_by_method: p.method.clone(),
                name,
                replaces: None,
            }),
            now,
        )?
        .ok_or_else(busy)?;
    Ok(with_cookie(
        creation_options(
            &rp,
            &p.user,
            &handle,
            &challenge,
            exclude,
            KeyUse::SecondStep,
        ),
        set,
    ))
}

/// Every key of a person, removed ones too (for `excludeCredentials`).
fn all_keys(conn: &Connection, user_id: i64) -> anyhow::Result<Vec<CredentialDescriptor>> {
    let mut stmt = conn
        .prepare("SELECT credential_id, transports FROM passkeys WHERE user_id = ?1 ORDER BY id")?;
    let rows = stmt
        .query_map(wemailit_sql::params![user_id], |r| {
            Ok((r.get::<Vec<u8>>(0)?, r.get::<String>(1)?))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .map(|(id, t)| CredentialDescriptor {
            kind: "public-key".to_owned(),
            id: b64url(&id),
            transports: t
                .split(',')
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
                .collect(),
        })
        .collect())
}

/// A new key's answer.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistrationRequest {
    /// `PublicKeyCredential.toJSON()` of the answer.
    pub credential: RegistrationCredential,
}

/// Finish adding the security key at the set-up stage (D30).
///
/// Turns two-step verification on; the pending sign-in moves to stage
/// `codes` (make the recovery codes with `POST /auth/two-step/recovery-codes`,
/// then finish). Ends the person's other sessions and pending sign-ins.
#[utoipa::path(
    post,
    path = "/auth/two-step/setup/security-key/finish",
    tag = "auth",
    security(("pendingSignIn" = [], "csrf" = [])),
    request_body = RegistrationRequest,
    responses(
        (status = 204, description = "Added; two-step verification is on"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`wrong_step`, `challenge_expired` or `passkeys_unavailable`", body = ApiError),
        (status = 422, description = "`key_refused`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: the stage, the key, two-step on
pub async fn set_up_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentPending,
    ApiJson(body): ApiJson<RegistrationRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let p = current.pending.clone();
    refuse_stage(&p, PendingStage::SetUp)?;
    let rp = available(relying_party(&state))?;
    let hash = current.token_hash;
    let taken = registration_client_data(&body.credential)
        .and_then(|cdj| take_challenge(&state, &headers, &cdj, Purpose::SetUpKey, now))
        .filter(|(_, r)| r.owner.is_some_and(|(h, u)| h == hash && u == p.user.id));
    let Some((challenge, record)) = taken else {
        return Err(AppError::challenge_expired());
    };
    let Some(intent) = record.intent else {
        return Err(AppError::challenge_expired());
    };
    let ip_text = ip.to_string();
    let (new, transports, discoverable) =
        match check_registration(&rp, &challenge, &body.credential) {
            Ok(x) => x,
            Err(r) => {
                log_key_refused(&state, &p.user, r.reason(), &ip_text, now).await?;
                return Err(AppError::key_refused());
            }
        };
    let pending = p.clone();
    let ip_for_tx = ip_text.clone();
    let rp_id = rp.id.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            match store::live_pending_sign_in(&tx, &hash, now)? {
                Some(fresh) if fresh.stage == PendingStage::SetUp => {}
                _ => return Ok(Err(AppError::wrong_step())),
            }
            if relink_gone(&tx, &pending, &hash, now)?
                || provisional_gone(&tx, &pending, &hash, now)?
            {
                tx.commit()?;
                return Ok(Err(AppError::unauthenticated()));
            }
            if store::two_step_on(&tx, pending.user.id)? || !pk::settings(&tx)?.second_step {
                return Ok(Err(AppError::wrong_step()));
            }
            let Some(key_id) = insert_key(
                &tx,
                &pending.user,
                &new,
                &rp_id,
                &intent,
                &transports,
                discoverable,
                now,
            )?
            else {
                audit(
                    &tx,
                    Some(&pending.user),
                    "passkey.refused",
                    &ip_for_tx,
                    serde_json::json!({ "reason": "duplicate_or_limit" }),
                    now,
                )?;
                tx.commit()?;
                return Ok(Err(AppError::key_refused()));
            };
            audit(
                &tx,
                Some(&pending.user),
                "passkey.added",
                &ip_for_tx,
                serde_json::json!({ "use": KeyUse::SecondStep.as_str(), "atSignIn": true }),
                now,
            )?;
            turn_on_at_pending(
                &tx,
                &pending,
                &hash,
                PendingStage::SetUp,
                key_id,
                &ip_for_tx,
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await?;
    match outcome {
        Ok(()) => {
            state
                .deferred_mailboxes()
                .forget_user(p.user.id, Some(&hash));
            Ok((
                StatusCode::NO_CONTENT,
                [(header::SET_COOKIE, clear_cookie(challenge_cookie(&state)))],
            )
                .into_response())
        }
        Err(e) => {
            if matches!(&e, AppError::Api { status, .. } if *status == StatusCode::UNAUTHORIZED) {
                state.deferred_mailboxes().forget(&hash);
            }
            Err(e)
        }
    }
}

/// Stores a verified new key (inside the caller's transaction). `None` when
/// the credential id is already stored (removed keys too) or the person has
/// the most keys allowed.
#[allow(clippy::too_many_arguments)]
fn insert_key(
    conn: &Connection,
    user: &User,
    new: &webauthn::NewCredential,
    rp_id: &str,
    intent: &Intent,
    transports: &str,
    discoverable: Option<bool>,
    now: i64,
) -> anyhow::Result<Option<i64>> {
    let replacing = i64::from(intent.replaces.is_some());
    if pk::count(conn, user.id)? - replacing >= pk::MAX_KEYS_PER_PERSON {
        return Ok(None);
    }
    let public_id = super::admin::new_public_id()?;
    pk::insert(
        conn,
        &pk::NewPasskey {
            public_id: &public_id,
            user_id: user.id,
            credential_id: &new.credential_id,
            public_key: &new.public_key,
            algorithm: new.algorithm,
            rp_id,
            key_use: intent.key_use,
            added_by_method: &intent.added_by_method,
            name: &intent.name,
            discoverable,
            backup_eligible: new.backup_eligible,
            backup_state: new.backup_state,
            transports,
            aaguid: &new.aaguid,
            sign_count: new.sign_count,
        },
        now,
    )
}

// ---------------------------------------------------------------------------
// The signed-in person's keys
// ---------------------------------------------------------------------------

/// What the server allows a key to do (D27: the words follow this, never the
/// unsigned "discoverable" answer alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyUseView {
    /// Signs in (and is a second step).
    SignIn,
    /// Second step only.
    SecondStep,
}

impl From<KeyUse> for KeyUseView {
    fn from(u: KeyUse) -> Self {
        match u {
            KeyUse::SignIn => Self::SignIn,
            KeyUse::SecondStep => Self::SecondStep,
        }
    }
}

/// The word the list shows (D27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyLabel {
    /// A sign-in key the browser said is discoverable.
    Passkey,
    /// Any other key.
    SecurityKey,
}

/// Whether a key works now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    /// Works.
    Usable,
    /// Paused after a counter regression (it may have been copied): Remove only
    /// (D16).
    Paused,
    /// Made for an older address of this server: Remove only (D4).
    OldAddress,
    /// Removed (administrator views only).
    Removed,
}

/// One key. Never includes the credential id or the public key.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    /// Opaque id.
    pub id: String,
    /// The person's name for it.
    pub name: String,
    /// The word to show.
    pub label: KeyLabel,
    /// What it may do.
    #[serde(rename = "use")]
    pub key_use: KeyUseView,
    /// Synced (backup eligible), such as a passkey in a password manager.
    pub synced: bool,
    /// When it was added.
    pub created_at: i64,
    /// When it was last used.
    pub last_used_at: Option<i64>,
    /// Whether it works now.
    pub state: KeyState,
    /// When it was removed (administrator views only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<i64>,
    /// Who removed it (administrator views only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_by: Option<String>,
    /// Why (administrator views only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_reason: Option<String>,
}

fn key_view(k: &Passkey, rp_id: Option<&str>) -> KeyView {
    KeyView {
        id: k.public_id.clone(),
        name: k.name.clone(),
        label: if k.key_use == KeyUse::SignIn && k.discoverable == Some(true) {
            KeyLabel::Passkey
        } else {
            KeyLabel::SecurityKey
        },
        key_use: k.key_use.into(),
        synced: k.backup_eligible,
        created_at: k.created_at,
        last_used_at: k.last_used_at,
        state: if k.removed_at.is_some() {
            KeyState::Removed
        } else if k.paused.is_some() {
            KeyState::Paused
        } else if rp_id != Some(k.rp_id.as_str()) {
            KeyState::OldAddress
        } else {
            KeyState::Usable
        },
        removed_at: k.removed_at,
        removed_by: k.removed_by.clone(),
        removed_reason: k.removed_reason.clone(),
    }
}

/// Why this session cannot add a key now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AddBlocked {
    /// Passkeys do not work here (not https), both switches are off, or Security
    /// Keys As A Second Step is off and the key could not be used (a
    /// second-step key, or a first key that would turn two-step verification
    /// on).
    Unavailable,
    /// The administrator recovery sign-in adds nothing (D13).
    RecoverySession,
    /// Ten keys already (D24).
    Limit,
    /// This session cannot Confirm It Is You (single sign-on without two-step
    /// verification): the first key is added at sign-in when a second step is
    /// asked (D30).
    NoSecondStepYet,
    /// As `noSecondStepYet`, but this server never asks for a second step
    /// after this sign-in, so there is nowhere to add a key yet (D30).
    SecondStepNeverAsked,
}

/// The signed-in person's keys.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasskeysResponse {
    /// Keys that are not removed, oldest first.
    pub keys: Vec<KeyView>,
    /// Most keys allowed (10).
    pub max_keys: i64,
    /// What a key added from this session may do (D10 to D12).
    pub add_use: KeyUseView,
    /// Why no key can be added from this session now, else `null`.
    pub add_blocked: Option<AddBlocked>,
    /// The administrator allows signing in with a passkey. While `false`, a
    /// key with `use: signIn` is kept and works as a second step, and signs
    /// in again when this is turned back on: screens must not call it a way
    /// to sign in until then (D27).
    pub sign_in_allowed: bool,
    /// The administrator allows keys as the second step.
    pub second_step_allowed: bool,
    /// Two-step verification is on (the stored fact, D9).
    pub two_step_on: bool,
    /// Unused recovery codes.
    pub recovery_codes_left: i64,
}

/// The key use a session adds (D10 to D12): a WeMailIt-password session (a
/// passkey session too, same root) adds sign-in keys; Mail Account and single
/// sign-on sessions add second-step keys; the recovery sign-in adds none.
fn add_use_of(session: &store::Session) -> Option<KeyUse> {
    match session.method.as_str() {
        store::SESSION_METHOD_RECOVERY => None,
        _ if session.kind == SessionKind::Recovery => None,
        store::SESSION_METHOD_LOCAL => Some(KeyUse::SignIn),
        _ => Some(KeyUse::SecondStep),
    }
}

/// The signed-in person's passkeys and security keys.
#[utoipa::path(
    get,
    path = "/account/passkeys",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "The keys", body = PasskeysResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<PasskeysResponse>> {
    let rp_id = relying_party(&state).map(|rp| rp.id);
    let session = current.session.clone();
    let uid = session.user.id;
    let rp_for = rp_id.clone();
    let (keys, settings, left, asked, fact) = state
        .db()
        .call(move |c| {
            let ts_settings = store::two_step_settings(c)?;
            Ok((
                pk::of_person(c, uid)?,
                pk::settings(c)?,
                store::recovery_codes_left(c, uid)?,
                crate::two_step::asks_after(
                    &ts_settings,
                    crate::two_step::FirstStep::of_method(&session.method),
                ),
                store::two_step_on(c, uid)?,
            ))
        })
        .await?;
    let add = add_use_of(&current.session);
    // As `account::confirm_kind`: only a single sign-on session without
    // two-step verification cannot confirm.
    let can_confirm = current.session.user.two_step_enabled
        || crate::two_step::FirstStep::of_method(&current.session.method)
            != crate::two_step::FirstStep::SingleSignOn;
    // As `register_begin` (L4): without keys as a second step, only a sign-in
    // key of a person whose two-step verification is already on is useful.
    let useless = !settings.second_step && (add == Some(KeyUse::SecondStep) || !fact);
    let add_blocked = if rp_for.is_none() || !(settings.sign_in || settings.second_step) || useless
    {
        Some(AddBlocked::Unavailable)
    } else if add.is_none() {
        Some(AddBlocked::RecoverySession)
    } else if i64::try_from(keys.len()).unwrap_or(i64::MAX) >= pk::MAX_KEYS_PER_PERSON {
        Some(AddBlocked::Limit)
    } else if !can_confirm {
        Some(if asked {
            AddBlocked::NoSecondStepYet
        } else {
            AddBlocked::SecondStepNeverAsked
        })
    } else {
        None
    };
    Ok(Json(PasskeysResponse {
        keys: keys.iter().map(|k| key_view(k, rp_id.as_deref())).collect(),
        max_keys: pk::MAX_KEYS_PER_PERSON,
        add_use: add.unwrap_or(KeyUse::SecondStep).into(),
        add_blocked,
        sign_in_allowed: settings.sign_in,
        second_step_allowed: settings.second_step,
        two_step_on: current.session.user.two_step_enabled,
        recovery_codes_left: left,
    }))
}

/// Start adding a key (D29).
///
/// Needs a fresh "Confirm It Is You", and **uses it up**: one proof, one key.
/// What the key may do follows this session (D10 to D12). With `replaces`, the
/// old key is removed when the new one is added (D15).
#[utoipa::path(
    post,
    path = "/account/passkeys/register/begin",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = NewKeyRequest,
    responses(
        (status = 200, description = "The options; the challenge cookie is set", body = CreationOptions),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, `confirm_required`, or `forbidden` (the recovery sign-in adds no key)", body = ApiError),
        (status = 404, description = "`not_found`: no such key to replace", body = ApiError),
        (status = 409, description = "`passkeys_unavailable` (also: a key that could not be used while keys as a second step are off), or `conflict`: ten keys already", body = ApiError),
        (status = 422, description = "`validation_failed`: `name`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn register_begin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentSession,
    ApiJson(body): ApiJson<NewKeyRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    // First, so the recovery sign-in is refused the same way whether or not
    // passkeys are available on this server.
    let Some(key_use) = add_use_of(&current.session) else {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "The recovery sign-in cannot add a key.",
        ));
    };
    let rp = available(relying_party(&state))?;
    let name = valid_name(&body.name)?;
    super::account::require_proof(&current, now)?;
    limit_person(&state, current.session.user.id, now)?;
    let user = current.session.user.clone();
    let hash = current.token_hash;
    let replaces = body.replaces.clone();
    let prepared = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let s = pk::settings(&tx)?;
            if !(s.sign_in || s.second_step) {
                return Ok(Err(AppError::passkeys_unavailable()));
            }
            // L4: a key that could be used for nothing is not added. A
            // second-step key needs Security Keys As A Second Step; so does
            // a first sign-in key, which would turn two-step verification on
            // with a second step that cannot be used.
            if !s.second_step
                && (key_use == pk::KeyUse::SecondStep || !store::two_step_on(&tx, user.id)?)
            {
                return Ok(Err(AppError::passkeys_unavailable()));
            }
            let replaces = match replaces {
                Some(id) => match pk::by_public_id(&tx, user.id, &id)? {
                    Some(k) if k.removed_at.is_none() => Some(k.id),
                    _ => return Ok(Err(not_found())),
                },
                None => None,
            };
            if pk::count(&tx, user.id)? - i64::from(replaces.is_some()) >= pk::MAX_KEYS_PER_PERSON {
                return Ok(Err(conflict(
                    "You have 10 keys, the most allowed. Remove one to add another.",
                )));
            }
            // D29: starting a registration uses up the proof, with a
            // guarded write: of requests sent together only one gets it (L1).
            if !store::use_up_proof(&tx, &hash, now)? {
                return Ok(Err(AppError::confirm_required()));
            }
            let handle = pk::ensure_user_handle(&tx, user.id, now)?;
            let exclude = all_keys(&tx, user.id)?;
            tx.commit()?;
            Ok(Ok((handle, exclude, replaces)))
        })
        .await??;
    let (handle, exclude, replaces) = prepared;
    let (browser, set) = browser_token(&state, &headers)?;
    let challenge = state
        .passkey_challenges()
        .issue(
            Purpose::Register,
            Some((hash, current.session.user.id)),
            browser,
            crate::net::throttle_key(ip),
            Some(Intent {
                key_use,
                added_by_method: current.session.method.clone(),
                name,
                replaces,
            }),
            now,
        )?
        .ok_or_else(busy)?;
    Ok(with_cookie(
        creation_options(
            &rp,
            &current.session.user,
            &handle,
            &challenge,
            exclude,
            key_use,
        ),
        set,
    ))
}

/// The key that was added.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredResponse {
    /// The new key.
    pub key: KeyView,
    /// Ten new recovery codes when this key turned two-step verification on
    /// (shown only here; D9), else `null`.
    pub recovery_codes: Option<Vec<String>>,
}

/// Finish adding a key.
///
/// The first key while two-step verification is off turns it on, with new
/// recovery codes, and ends every other session and pending sign-in of the
/// person (D9). A replaced key is removed in the same step (D15).
#[utoipa::path(
    post,
    path = "/account/passkeys/register/finish",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = RegistrationRequest,
    responses(
        (status = 200, description = "Added", body = RegisteredResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`challenge_expired` or `passkeys_unavailable`", body = ApiError),
        (status = 422, description = "`key_refused`: the answer could not be checked, the key is already added, or ten keys already", body = ApiError),
    )
)]
#[allow(clippy::too_many_lines)] // one transaction: the key, the replaced key, two-step on
pub async fn register_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentSession,
    ApiJson(body): ApiJson<RegistrationRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let rp = available(relying_party(&state))?;
    let hash = current.token_hash;
    let user = current.session.user.clone();
    let taken = registration_client_data(&body.credential)
        .and_then(|cdj| take_challenge(&state, &headers, &cdj, Purpose::Register, now))
        .filter(|(_, r)| r.owner.is_some_and(|(h, u)| h == hash && u == user.id));
    let Some((challenge, record)) = taken else {
        return Err(AppError::challenge_expired());
    };
    let Some(intent) = record.intent else {
        return Err(AppError::challenge_expired());
    };
    let ip_text = ip.to_string();
    let (new, transports, discoverable) =
        match check_registration(&rp, &challenge, &body.credential) {
            Ok(x) => x,
            Err(r) => {
                log_key_refused(&state, &user, r.reason(), &ip_text, now).await?;
                return Err(AppError::key_refused());
            }
        };
    let st = state.clone();
    let rp_id = rp.id.clone();
    let u = user.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // L2: the session may have ended, or the person been blocked,
            // while the answer was on its way (Block Person, a password
            // change, Reset): then no key is added. The switches are read
            // again here too (L4).
            if store::session_origin(&tx, &hash)?.is_none()
                || store::user_by_id(&tx, u.id)?.is_none_or(|p| p.disabled)
            {
                return Ok(Err(AppError::unauthenticated()));
            }
            let s = pk::settings(&tx)?;
            // Both off, or keys as a second step off and the key useless.
            if !s.second_step
                && (!s.sign_in
                    || intent.key_use == KeyUse::SecondStep
                    || !store::two_step_on(&tx, u.id)?)
            {
                return Ok(Err(AppError::passkeys_unavailable()));
            }
            let Some(key_id) = insert_key(
                &tx,
                &u,
                &new,
                &rp_id,
                &intent,
                &transports,
                discoverable,
                now,
            )?
            else {
                audit(
                    &tx,
                    Some(&u),
                    "passkey.refused",
                    &ip_text,
                    serde_json::json!({ "reason": "duplicate_or_limit" }),
                    now,
                )?;
                tx.commit()?;
                return Ok(Ok(None));
            };
            let mut ended = 0;
            let mut replaced = None;
            let mut forgotten_on_replace = 0;
            if let Some(old) = intent.replaces {
                if let Some(k) = pk::by_id(&tx, old)? {
                    if k.user_id == u.id && pk::mark_removed(&tx, old, &u.email, "replaced", now)? {
                        ended += pk::end_sessions_of(&tx, &[old])?;
                        // M2: as when an authenticator app is replaced.
                        forgotten_on_replace = pk::forget_trusted_browsers_of(&tx, &[old])?;
                        replaced = Some(k.public_id);
                    }
                }
            }
            let codes = if store::two_step_on(&tx, u.id)? {
                None
            } else {
                // D9: the first second step turns two-step verification on.
                pk::set_two_step_on(&tx, u.id, now)?;
                let codes = crate::two_step::replace_recovery_codes(&tx, st.keys(), &u, now)?;
                ended += store::delete_other_user_sessions(&tx, u.id, &hash)?;
                let forgotten = store::delete_user_trusted_browsers(&tx, u.id)?;
                audit(
                    &tx,
                    Some(&u),
                    "two_step.turned_on",
                    &ip_text,
                    serde_json::json!({
                        "atSignIn": false,
                        "with": "security_key",
                        "trustedBrowsersForgotten": forgotten,
                    }),
                    now,
                )?;
                Some(codes)
            };
            let key = pk::by_id(&tx, key_id)?
                .ok_or_else(|| anyhow::anyhow!("the key just added is gone"))?;
            audit(
                &tx,
                Some(&u),
                "passkey.added",
                &ip_text,
                serde_json::json!({
                    "keyId": key.public_id,
                    "use": key.key_use.as_str(),
                    "addedBy": key.added_by_method,
                    "replaced": replaced,
                    "sessionsEnded": ended,
                    "trustedBrowsersForgotten": forgotten_on_replace,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(Some((key, codes))))
        })
        .await??;
    let Some((key, codes)) = outcome else {
        return Err(AppError::key_refused());
    };
    if codes.is_some() {
        state.deferred_mailboxes().forget_user(user.id, None);
    }
    let body = RegisteredResponse {
        key: key_view(&key, Some(&rp.id)),
        recovery_codes: codes.map(|c| c.iter().map(|s| s.to_string()).collect()),
    };
    Ok((
        [(header::SET_COOKIE, clear_cookie(challenge_cookie(&state)))],
        Json(body),
    )
        .into_response())
}

/// A new name.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameRequest {
    /// 1 to 64 characters.
    pub name: String,
}

/// Rename one of your keys.
#[utoipa::path(
    put,
    path = "/account/passkeys/{keyId}",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("keyId" = String, Path, description = "From `GET /account/passkeys`")),
    request_body = RenameRequest,
    responses(
        (status = 204, description = "Renamed"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, or `forbidden`: the recovery sign-in cannot change keys", body = ApiError),
        (status = 404, description = "`not_found`: none of yours has this id", body = ApiError),
        (status = 422, description = "`validation_failed`: `name`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn rename(
    State(state): State<AppState>,
    current: CurrentSession,
    Path(key_id): Path<String>,
    ApiJson(body): ApiJson<RenameRequest>,
) -> ApiResult<StatusCode> {
    refuse_recovery(&current)?;
    let name = valid_name(&body.name)?;
    let uid = current.session.user.id;
    limit_person(&state, uid, state.clock().now())?;
    let found = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let found = pk::rename(&tx, uid, &key_id, &name)?;
            tx.commit()?;
            Ok(found)
        })
        .await?;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found())
    }
}

/// After removing a key.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedResponse {
    /// Unused recovery codes left.
    pub recovery_codes_left: i64,
    /// Sessions that ended because the key was their first or second step.
    pub sessions_ended: usize,
}

/// Whether removing `key` would leave the person with no second step at all
/// while two-step verification is on and no recovery codes are left (the one
/// case D15 refuses).
fn last_second_step_without_codes(
    conn: &Connection,
    user: &User,
    removing: &[i64],
    rp_id: Option<&str>,
) -> anyhow::Result<bool> {
    if !store::two_step_on(conn, user.id)? || store::recovery_codes_left(conn, user.id)? > 0 {
        return Ok(false);
    }
    if store::two_step_credential(conn, user.id)?.is_some() {
        return Ok(false);
    }
    let usable: Vec<i64> = pk::of_person(conn, user.id)?
        .into_iter()
        .filter(|k| k.usable_for(rp_id))
        .map(|k| k.id)
        .collect();
    // Refused only when this takes away the last usable second step; a
    // person who already had none is not made worse by removing more.
    let others = usable.iter().any(|id| !removing.contains(id));
    let takes_one = usable.iter().any(|id| removing.contains(id));
    Ok(takes_one && !others)
}

/// Remove one of your keys.
///
/// Needs a fresh "Confirm It Is You". The key is marked removed and kept
/// (never restored); every session and pending sign-in where it was the
/// first or the second step ends (D15). Two-step verification stays on. It
/// is refused only when it is your last second step and no recovery codes are
/// left: then replace it, or ask an administrator.
#[utoipa::path(
    post,
    path = "/account/passkeys/{keyId}/remove",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("keyId" = String, Path, description = "From `GET /account/passkeys`")),
    request_body = EmptyBody,
    responses(
        (status = 200, description = "Removed", body = RemovedResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`, `confirm_required`, or `forbidden`: the recovery sign-in cannot change keys", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: your last second step, and no recovery codes are left", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(key_id): Path<String>,
    ApiJson(_empty): ApiJson<EmptyBody>,
) -> ApiResult<Json<RemovedResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    limit_person(&state, current.session.user.id, now)?;
    let user = current.session.user.clone();
    let rp_id = relying_party(&state).map(|rp| rp.id);
    let ip_text = ip.to_string();
    let out = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let Some(key) = pk::by_public_id(&tx, user.id, &key_id)?.filter(|k| k.removed_at.is_none())
            else {
                return Ok(Err(not_found()));
            };
            if last_second_step_without_codes(&tx, &user, &[key.id], rp_id.as_deref())? {
                return Ok(Err(conflict(
                    "This is your last second step and no recovery codes are left. Replace it, or ask an administrator.",
                )));
            }
            pk::mark_removed(&tx, key.id, &user.email, "removed", now)?;
            let ended = pk::end_sessions_of(&tx, &[key.id])?;
            // M2: a browser trusted after this key asks again.
            let forgotten = pk::forget_trusted_browsers_of(&tx, &[key.id])?;
            let left = store::recovery_codes_left(&tx, user.id)?;
            audit(
                &tx,
                Some(&user),
                "passkey.removed",
                &ip_text,
                serde_json::json!({
                    "keyId": key.public_id,
                    "use": key.key_use.as_str(),
                    "sessionsEnded": ended,
                    "trustedBrowsersForgotten": forgotten,
                    "recoveryCodesLeft": left,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(RemovedResponse {
                recovery_codes_left: left,
                sessions_ended: ended,
            }))
        })
        .await??;
    state
        .deferred_mailboxes()
        .forget_user(current.session.user.id, None);
    Ok(Json(out))
}

/// Which keys to remove after a password change.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasswordChangeReviewRequest {
    /// Keys to remove (ids from `GET /account/passkeys`); the rest are kept.
    #[serde(default)]
    pub remove: Vec<String>,
    /// Remove every key.
    #[serde(default)]
    pub remove_all: bool,
}

/// The outcome of the review.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordChangeReviewResponse {
    /// Keys kept.
    pub kept: usize,
    /// Keys removed.
    pub removed: usize,
}

/// After changing the WeMailIt password: keep or remove each key (D28).
///
/// Only in the session the password change opened (it is marked when it is
/// opened), within 15 minutes of it, and once: that change proved the
/// password, so no other proof is asked. A session opened any other way (a
/// passkey, single sign-on, Mailbox Login or another password sign-in) gets
/// `confirm_required`, and so does a second review. Removed keys are marked
/// and kept, their sessions end and the person's trusted browsers are
/// forgotten; the audit entry counts keys kept and removed. Remove's
/// last-second-step rule holds: with no recovery codes left, the last usable
/// second step stays.
#[utoipa::path(
    post,
    path = "/account/passkeys/password-change-review",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = PasswordChangeReviewRequest,
    responses(
        (status = 200, description = "Done", body = PasswordChangeReviewResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`; `forbidden`: the recovery sign-in cannot remove keys; or `confirm_required`: not the session a password change opened in the last 15 minutes, or the review was already done", body = ApiError),
        (status = 404, description = "`not_found`: none of yours has one of these ids", body = ApiError),
        (status = 409, description = "`conflict`: this would remove your last second step and no recovery codes are left", body = ApiError),
    )
)]
pub async fn password_change_review(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<PasswordChangeReviewRequest>,
) -> ApiResult<Json<PasswordChangeReviewResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    let user = current.session.user.clone();
    let hash = current.token_hash;
    let ip_text = ip.to_string();
    let rp_id = relying_party(&state).map(|rp| rp.id);
    let out = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // M1: only the session Change Password opened carries the
            // marker, and the review uses it up. A refusal below returns
            // before the commit, so the marker stays for a corrected request.
            if !store::take_password_review(&tx, &hash, now)? {
                // The marker of a passed time is cleared for good.
                tx.commit()?;
                return Ok(Err(AppError::confirm_required()));
            }
            let keys: Vec<Passkey> = pk::of_person(&tx, user.id)?
                .into_iter()
                .filter(|k| k.removed_at.is_none())
                .collect();
            let mut chosen = Vec::new();
            for id in &body.remove {
                match keys.iter().find(|k| &k.public_id == id) {
                    Some(k) => chosen.push(k.id),
                    None => return Ok(Err(not_found())),
                }
            }
            if body.remove_all {
                chosen = keys.iter().map(|k| k.id).collect();
            }
            chosen.sort_unstable();
            chosen.dedup();
            // N2: the last-second-step rule of Remove holds here too.
            if last_second_step_without_codes(&tx, &user, &chosen, rp_id.as_deref())? {
                return Ok(Err(conflict(
                    "This would remove your last second step and no recovery codes are left. Make new recovery codes first.",
                )));
            }
            for id in &chosen {
                pk::mark_removed(&tx, *id, &user.email, "password_changed", now)?;
            }
            let ended = pk::end_sessions_of(&tx, &chosen)?;
            // M2: a browser trusted after one of these keys must not skip
            // the second step any more.
            let forgotten = if chosen.is_empty() {
                0
            } else {
                store::delete_user_trusted_browsers(&tx, user.id)?
            };
            let kept = keys.len() - chosen.len();
            audit(
                &tx,
                Some(&user),
                "passkey.password_change_review",
                &ip_text,
                serde_json::json!({
                    "kept": kept,
                    "removed": chosen.len(),
                    "sessionsEnded": ended,
                    "trustedBrowsersForgotten": forgotten,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(PasswordChangeReviewResponse {
                kept,
                removed: chosen.len(),
            }))
        })
        .await??;
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// Confirm It Is You with a key (D14)
// ---------------------------------------------------------------------------

/// Start confirming it is you with a passkey or security key.
#[utoipa::path(
    post,
    path = "/account/confirm/passkey/begin",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = EmptyBody,
    responses(
        (status = 200, description = "The options; the challenge cookie is set", body = RequestOptions),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`passkeys_unavailable`: no usable key, or keys as a second step are off", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn confirm_begin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentSession,
    ApiJson(_empty): ApiJson<EmptyBody>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let rp = available(relying_party(&state))?;
    let uid = current.session.user.id;
    limit_person(&state, uid, now)?;
    let rp_id = rp.id.clone();
    let keys = state
        .db()
        .call(move |c| {
            if !pk::settings(c)?.second_step {
                return Ok(Vec::new());
            }
            Ok(pk::of_person(c, uid)?
                .into_iter()
                .filter(|k| k.usable_for(Some(&rp_id)))
                .collect::<Vec<_>>())
        })
        .await?;
    if keys.is_empty() {
        return Err(AppError::passkeys_unavailable());
    }
    let (browser, set) = browser_token(&state, &headers)?;
    let challenge = state
        .passkey_challenges()
        .issue(
            Purpose::Confirm,
            Some((current.token_hash, uid)),
            browser,
            crate::net::throttle_key(ip),
            None,
            now,
        )?
        .ok_or_else(busy)?;
    Ok(with_cookie(
        request_options(&rp, &challenge, keys.iter().map(descriptor).collect()),
        set,
    ))
}

/// A key's answer to Confirm It Is You.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmKeyRequest {
    /// `PublicKeyCredential.toJSON()` of the answer.
    pub credential: AssertionCredential,
}

/// Finish confirming it is you with a key: a proof for the next 5 minutes in
/// this session. Wrong keys count towards the person's two-step lock.
#[utoipa::path(
    post,
    path = "/account/confirm/passkey/finish",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    request_body = ConfirmKeyRequest,
    responses(
        (status = 200, description = "Confirmed for 5 minutes in this session", body = super::account::ConfirmResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`csrf_rejected`", body = ApiError),
        (status = 409, description = "`challenge_expired` or `passkeys_unavailable`", body = ApiError),
        (status = 422, description = "`key_refused`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn confirm_finish(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    current: CurrentSession,
    ApiJson(body): ApiJson<ConfirmKeyRequest>,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let rp = available(relying_party(&state))?;
    let user = current.session.user.clone();
    let hash = current.token_hash;
    let attempt = reserve_code_attempt(&state, user.id, now)?;
    let taken = client_data_of(&body.credential)
        .and_then(|cdj| take_challenge(&state, &headers, &cdj, Purpose::Confirm, now))
        .filter(|(_, r)| r.owner.is_some_and(|(h, u)| h == hash && u == user.id));
    let Some((challenge, _)) = taken else {
        code_not_checked(&state, &attempt, now);
        return Err(AppError::challenge_expired());
    };
    let ip_text = ip.to_string();
    let assertion = match decode_assertion(&body.credential) {
        Ok(a) => a,
        Err(r) => {
            log_key_refused(&state, &user, r.reason(), &ip_text, now).await?;
            code_refused(&state, attempt, &user, &ip_text, now).await?;
            return Err(AppError::key_refused());
        }
    };
    let cred = assertion.credential_id.clone();
    let before = state
        .db()
        .call(move |c| Ok(pk::by_credential_id(c, &cred)?.map(|(k, _)| k.sign_count)))
        .await?;
    let until = now + crate::two_step::CONFIRM_SECONDS;
    let u = user.clone();
    let ip_for_tx = ip_text.clone();
    let result = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let key = match pk::by_credential_id(&tx, &assertion.credential_id)? {
                Some((k, _)) if k.user_id == u.id => k,
                Some(_) => return Ok(Err("not_this_person")),
                None => return Ok(Err("unknown_key")),
            };
            if let Err(r) = check_key_in(
                &tx,
                &rp,
                &challenge,
                &assertion,
                &key,
                before.unwrap_or(key.sign_count),
                Use::SecondStep,
                now,
            )? {
                tx.commit()?;
                return Ok(Err(r));
            }
            store::set_session_confirmed_until(&tx, &hash, until)?;
            audit(
                &tx,
                Some(&u),
                "account.confirmed",
                &ip_for_tx,
                serde_json::json!({ "with": "security_key", "keyId": key.public_id }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await?;
    match result {
        Ok(()) => {
            code_accepted(&state, &attempt, now);
            Ok((
                [(header::SET_COOKIE, clear_cookie(challenge_cookie(&state)))],
                Json(super::account::ConfirmResponse {
                    confirmed_until: until,
                }),
            )
                .into_response())
        }
        Err(reason) => {
            log_key_refused(&state, &user, reason, &ip_text, now).await?;
            code_refused(&state, attempt, &user, &ip_text, now).await?;
            Err(AppError::key_refused())
        }
    }
}

// ---------------------------------------------------------------------------
// Administration
// ---------------------------------------------------------------------------

/// The administrator's settings card (D19).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyAdminResponse {
    /// Passkeys can work here (the public URL is `https`).
    pub available: bool,
    /// The relying party id (the exact host of the public URL), `null` when
    /// not available.
    pub rp_id: Option<String>,
    /// Sign In With A Passkey. Default on.
    pub sign_in: bool,
    /// Security Keys As A Second Step. Default on.
    pub second_step: bool,
    /// People with at least one key.
    pub people_with_keys: i64,
    /// Keys (not removed).
    pub keys: i64,
    /// People whose only second step is keys (they would pass with a recovery
    /// code only if keys as a second step were turned off).
    pub keys_only_people: i64,
    /// Of those, people with no recovery codes left (they could not pass the
    /// second step at all until a reset; N7).
    pub keys_only_without_codes: i64,
    /// Keys made for an older address of this server (D4): shown with Remove
    /// only; changing the address back makes them work again.
    pub old_address_keys: i64,
}

fn admin_view(conn: &Connection, rp_id: Option<&str>) -> anyhow::Result<PasskeyAdminResponse> {
    let s = pk::settings(conn)?;
    let c = pk::counts(conn, rp_id)?;
    Ok(PasskeyAdminResponse {
        available: rp_id.is_some(),
        rp_id: rp_id.map(str::to_owned),
        sign_in: s.sign_in,
        second_step: s.second_step,
        people_with_keys: c.people_with_keys,
        keys: c.keys,
        keys_only_people: c.keys_only,
        keys_only_without_codes: c.keys_only_no_codes,
        old_address_keys: c.old_address,
    })
}

/// The passkey settings and counts.
#[utoipa::path(
    get,
    path = "/admin/passkeys",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Settings and counts", body = PasskeyAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn admin_get(
    State(state): State<AppState>,
    _current: CurrentSession,
) -> ApiResult<Json<PasskeyAdminResponse>> {
    let rp_id = relying_party(&state).map(|rp| rp.id);
    Ok(Json(
        state
            .db()
            .call(move |c| admin_view(c, rp_id.as_deref()))
            .await?,
    ))
}

/// New passkey settings. Send only the switch you change: a switch left out
/// keeps its stored value, so a page with an old copy of the other switch does
/// not turn it back (passkeysweb-sec L5).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasskeySettingsInput {
    /// Sign In With A Passkey; left out keeps the stored value.
    #[serde(default)]
    pub sign_in: Option<bool>,
    /// Security Keys As A Second Step; left out keeps the stored value.
    #[serde(default)]
    pub second_step: Option<bool>,
    /// Needed to turn Security Keys As A Second Step off while some people
    /// have keys as their only second step (D19, N7).
    #[serde(default)]
    pub acknowledge_keys_only: bool,
}

/// Change the passkey settings (D19).
///
/// Needs a fresh "Confirm It Is You". Turning passkey sign-in off ends the
/// sessions it opened and keeps every key. Turning keys as a second step off
/// ends the sessions a key was the second step of, and needs
/// `acknowledgeKeysOnly` while anyone has keys as their only second step.
/// Neither changes anyone's two-step verification.
#[utoipa::path(
    put,
    path = "/admin/passkeys",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = PasskeySettingsInput,
    responses(
        (status = 200, description = "Saved", body = PasskeyAdminResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 422, description = "`validation_failed`: `acknowledgeKeysOnly` is needed", body = ApiError),
    )
)]
pub async fn admin_put(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<PasskeySettingsInput>,
) -> ApiResult<Json<PasskeyAdminResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let rp_id = relying_party(&state).map(|rp| rp.id);
    let ip_text = ip.to_string();
    let admin = current.session.user.clone();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Neither switch sent: nothing changes, so nothing is written or audited.
            if body.sign_in.is_none() && body.second_step.is_none() {
                return Ok(Ok(admin_view(&tx, rp_id.as_deref())?));
            }
            let before = pk::settings(&tx)?;
            let after = pk::PasskeySettings {
                sign_in: body.sign_in.unwrap_or(before.sign_in),
                second_step: body.second_step.unwrap_or(before.second_step),
            };
            let counts = pk::counts(&tx, rp_id.as_deref())?;
            if before.second_step && !after.second_step && counts.keys_only > 0 && !body.acknowledge_keys_only {
                let mut e = Errors::default();
                e.add(
                    "acknowledgeKeysOnly",
                    "required",
                    "Some people have keys as their only second step. Confirm you understand they will need a recovery code.",
                );
                return Ok(Err(AppError::validation(e.into_vec())));
            }
            pk::put_settings(&tx, after, now)?;
            let mut ended = 0;
            let mut forgotten = 0;
            if before.sign_in && !after.sign_in {
                ended += pk::end_passkey_sign_in_sessions(&tx)?;
            }
            if before.second_step && !after.second_step {
                ended += end_security_key_sessions(&tx)?;
                // M2: a browser trusted after a key must not keep skipping
                // the second step; the trusted browsers do not record which
                // second step made them, so every key holder's are forgotten.
                forgotten = pk::forget_trusted_browsers_of_key_holders(&tx)?;
            }
            audit(
                &tx,
                Some(&admin),
                "settings.passkeys.updated",
                &ip_text,
                serde_json::json!({
                    "signIn": after.sign_in,
                    "secondStep": after.second_step,
                    "sessionsEnded": ended,
                    "trustedBrowsersForgotten": forgotten,
                    "keysOnlyPeople": counts.keys_only,
                    "keysOnlyWithoutCodes": counts.keys_only_no_codes,
                }),
                now,
            )?;
            let view = admin_view(&tx, rp_id.as_deref())?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

/// Ends the sessions and pending sign-ins whose second step was a key.
fn end_security_key_sessions(conn: &Connection) -> anyhow::Result<usize> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE second_step = 'security_key'",
        [],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE second_step = 'security_key'",
        [],
    )?)
}

/// One person's keys, for an administrator.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonKeysResponse {
    /// The person's keys, removed ones too (with who removed them and why).
    pub keys: Vec<KeyView>,
}

fn person_by_public_id(conn: &Connection, id: &str) -> anyhow::Result<Option<User>> {
    store::user_by_public_id(conn, id)
}

/// A person's passkeys and security keys. Readable from the recovery sign-in
/// too, so an administrator there can find the key to remove for another
/// person.
#[utoipa::path(
    get,
    path = "/admin/people/{userId}/passkeys",
    tag = "admin",
    security(("session" = [])),
    params(("userId" = String, Path, description = "Person id")),
    responses(
        (status = 200, description = "Their keys", body = PersonKeysResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
    )
)]
pub async fn admin_person_keys(
    State(state): State<AppState>,
    _current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<PersonKeysResponse>> {
    // Allowed from the recovery sign-in (owner's decision, 2026-12-05: an
    // administrator can always recover another person's account): Remove For
    // A Person needs the key's id. A read; still an administrator (route
    // class).
    let rp_id = relying_party(&state).map(|rp| rp.id);
    let keys = state
        .db()
        .call(move |c| {
            let Some(user) = person_by_public_id(c, &user_id)? else {
                return Ok(None);
            };
            let mut stmt =
                c.prepare("SELECT public_id FROM passkeys WHERE user_id = ?1 ORDER BY id")?;
            let ids = stmt
                .query_map(wemailit_sql::params![user.id], |r| r.get::<String>(0))?
                .collect::<wemailit_sql::Result<Vec<_>>>()?;
            let mut keys = Vec::new();
            for id in ids {
                if let Some(k) = pk::by_public_id(c, user.id, &id)? {
                    keys.push(key_view(&k, rp_id.as_deref()));
                }
            }
            Ok(Some(keys))
        })
        .await?;
    keys.map(|keys| Json(PersonKeysResponse { keys }))
        .ok_or_else(|| {
            AppError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "No such person.",
            )
        })
}

/// Why an administrator removes someone's key.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdminRemoveRequest {
    /// For the audit log and the person's list: 1 to 200 characters.
    pub reason: String,
}

/// Remove one of a person's keys (Remove For A Person).
///
/// Needs a fresh "Confirm It Is You" and a reason. The key is marked removed
/// and kept; every session and pending sign-in where it was a step ends. Unlike
/// the person's own Remove, never refused: this is the way out when it was
/// their last second step and no recovery codes are left (D15).
///
/// Works from the recovery sign-in too (an administrator can always recover
/// another person's account), but there never on your own keys (409); the
/// audit entry has `fromRecoverySignIn`.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/passkeys/{keyId}/remove",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(
        ("userId" = String, Path, description = "Person id"),
        ("keyId" = String, Path, description = "Key id from `GET /admin/people/{userId}/passkeys`"),
    ),
    request_body = AdminRemoveRequest,
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (not an administrator), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: your own key, from the recovery sign-in", body = ApiError),
        (status = 422, description = "`validation_failed`: `reason`", body = ApiError),
    )
)]
pub async fn admin_remove(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path((user_id, key_id)): Path<(String, String)>,
    ApiJson(body): ApiJson<AdminRemoveRequest>,
) -> ApiResult<StatusCode> {
    // Allowed from the recovery sign-in too (owner's decision, 2026-12-05: an
    // administrator can always recover another person's account). Still an
    // administrator (route class), still a fresh proof, never your own keys
    // from there, and the audit entry says the recovery sign-in was used.
    let from_recovery = current.session.kind == SessionKind::Recovery;
    let now = state.clock().now();
    super::account::require_proof(&current, now)?;
    let reason = body.reason.trim().to_owned();
    if reason.is_empty()
        || reason.chars().count() > REMOVE_REASON_MAX
        || reason.chars().any(char::is_control)
    {
        let mut e = Errors::default();
        e.add(
            "reason",
            "invalid",
            "Give a reason of 1 to 200 characters on one line.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    let admin = current.session.user.clone();
    let ip_text = ip.to_string();
    let cur = current.clone();
    let target = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Read again here: another administrator may have blocked or
            // demoted this one a moment ago.
            if !super::people::actor_still_administrator(&tx, &cur)? {
                return Ok(Err(super::people::no_longer_administrator()));
            }
            let Some(user) = person_by_public_id(&tx, &user_id)? else {
                return Ok(Ok(None));
            };
            if from_recovery && user.id == admin.id {
                return Ok(Err(conflict(
                    "You cannot remove your own keys from the recovery sign-in. Sign in normally to do this.",
                )));
            }
            if store::out_of_group_reach(&tx, admin.id, &user)? {
                return Ok(Err(super::admin::group_administrator_refused()));
            }
            let Some(key) =
                pk::by_public_id(&tx, user.id, &key_id)?.filter(|k| k.removed_at.is_none())
            else {
                return Ok(Ok(None));
            };
            pk::mark_removed(&tx, key.id, &admin.email, &reason, now)?;
            let ended = pk::end_sessions_of(&tx, &[key.id])?;
            // M2: the person's trusted browsers ask for the second step again.
            let forgotten = pk::forget_trusted_browsers_of(&tx, &[key.id])?;
            audit(
                &tx,
                Some(&admin),
                "passkey.removed_by_administrator",
                &ip_text,
                serde_json::json!({
                    "target": user.email,
                    "targetId": user.public_id,
                    "keyId": key.public_id,
                    "reason": crate::api::auth::audit_target(&reason),
                    "sessionsEnded": ended,
                    "trustedBrowsersForgotten": forgotten,
                    "fromRecoverySignIn": from_recovery,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(Some(user.id)))
        })
        .await??;
    let Some(target) = target else {
        return Err(AppError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "No such key.",
        ));
    };
    state.deferred_mailboxes().forget_user(target, None);
    Ok(StatusCode::NO_CONTENT)
}

/// At start: keys made for another address than the current one (D4) are
/// kept and shown with Remove only; a warning goes to the log, and the
/// sessions where such a key was a step end (they belong to the old address).
/// Nothing changes anyone's two-step verification.
///
/// # Errors
///
/// Database errors.
pub fn sweep_old_address(conn: &Connection, rp_id: Option<&str>) -> anyhow::Result<()> {
    let old = pk::count_old_address(conn, rp_id)?;
    if old > 0 {
        tracing::warn!(
            keys = old,
            "some passkeys and security keys were made for another address of this server \
             (WEMAILIT_PUBLIC_URL changed, or it is not https). They are kept and work again \
             if the address is changed back; people can remove them."
        );
        pk::end_old_address_sessions(conn, rp_id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(c: &Challenges, purpose: Purpose, address: &str, now: i64) -> bool {
        let owner = (purpose != Purpose::SignIn).then_some(([7u8; 32], 1));
        c.issue(purpose, owner, [1u8; 32], address.to_owned(), None, now)
            .unwrap()
            .is_some()
    }

    /// L7 and the total cap (D23): sign-in challenges fill only their own
    /// share; owned challenges still get through, and a sign-in request
    /// never drops an owned one.
    #[test]
    fn the_total_cap_holds_per_kind() {
        let c = Challenges::default();
        let now = 1_000;
        // One owned challenge from an address that then asks for many
        // sign-in challenges.
        assert!(issue(&c, Purpose::Register, "a0", now));
        let per = MAX_WAITING_PER_ADDRESS;
        let addresses = MAX_CHALLENGES / per;
        for a in 0..addresses {
            for _ in 0..per {
                assert!(issue(&c, Purpose::SignIn, &format!("a{a}"), now));
            }
        }
        assert_eq!(c.len(), MAX_CHALLENGES + 1);
        // The sign-in share is full: a new address gets nothing.
        assert!(!issue(&c, Purpose::SignIn, "new", now));
        // An address at its own limit drops its oldest sign-in challenge.
        assert!(issue(&c, Purpose::SignIn, "a1", now));
        assert_eq!(c.len(), MAX_CHALLENGES + 1);
        // "a0" asked for 50 sign-in challenges after its owned one: the owned
        // one is still there (it was never counted with them).
        let owned = c
            .lock()
            .0
            .values()
            .filter(|r| r.purpose != Purpose::SignIn)
            .count();
        assert_eq!(owned, 1);
        // Owned challenges still get through.
        for p in [
            Purpose::SecondStep,
            Purpose::SetUpKey,
            Purpose::Confirm,
            Purpose::Register,
        ] {
            assert!(issue(&c, p, "new", now));
        }
        // After five minutes everything is gone.
        assert!(issue(&c, Purpose::SignIn, "new", now + CHALLENGE_SECONDS));
        assert_eq!(c.len(), 1);
    }

    /// Owned challenges have their own cap too: they never take sign-in's.
    #[test]
    fn owned_challenges_have_their_own_cap() {
        let c = Challenges::default();
        let now = 1_000;
        let per = MAX_WAITING_PER_ADDRESS;
        for a in 0..MAX_CHALLENGES / per {
            for _ in 0..per {
                assert!(issue(&c, Purpose::Confirm, &format!("o{a}"), now));
            }
        }
        assert!(!issue(&c, Purpose::SecondStep, "new", now));
        assert!(issue(&c, Purpose::SignIn, "new", now));
    }
}
