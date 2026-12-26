//! Single sign-on routes: `GET /auth/oidc/{slug}/start` and
//! `GET /auth/oidc/{slug}/callback` (not under `/api/v1`: the callback is the
//! redirect URL administrators register at their provider). Both are browser
//! navigations and answer only with `303` redirects, never with provider text.
//!
//! # Start
//!
//! Refused when the browser says the navigation came from another site
//! (`Sec-Fetch-Site: cross-site`); allowed without the header, and for
//! `same-origin`, `same-site` and `none`. Needs setup complete, Single Sign-On
//! on, the provider with a stored client
//! secret, and `WEMAILIT_PUBLIC_URL` (the redirect URI is
//! `<public URL>/auth/oidc/<slug>/callback`, never taken from request headers).
//! Fetches the discovery document (cached), stores a [`Flow`] (state, nonce, PKCE
//! verifier; 10 minutes) under the hash of a new random token, sets that token in
//! the `__Host-wemailit_oidc` cookie (`HttpOnly`, `Secure`, `SameSite=Lax`, so it
//! comes back on the provider's cross-site redirect; nothing else reads it) and
//! sends the browser to the provider with `response_type=code`, the scopes,
//! `state`, `nonce` and an `S256` code challenge.
//!
//! # Callback
//!
//! 1. Per-address throttle (shared with start).
//! 2. The flow of the cookie is **removed** (single use, also under a race),
//!    then checked: the provider slug, unchanged issuer and client id, `state`.
//! 3. Code exchange at the token endpoint (client secret by HTTP Basic or form,
//!    PKCE verifier). Only the ID token is kept; nothing is stored afterwards.
//! 4. ID token validation ([`crate::oidc::jwt`]): signature by `kid` against the
//!    provider's keys (one refresh for an unknown `kid`, at most once a minute),
//!    `iss`, `aud`/`azp`, times, `nonce`, `sub`.
//! 5. In one transaction: the sign-in settings and the provider are read again;
//!    unless single sign-on is on and the provider still has the flow's id,
//!    issuer and client id, the sign-in is refused (`settings_changed`). The
//!    person is found by (provider, issuer, client id, subject), **never by
//!    email**. Without a link, a person is created (role `user`) only when the
//!    provider creates people automatically, the address (from the configured
//!    claim) is ASCII only, no person has that email address (an existing
//!    account is never linked or taken over), and fewer than
//!    `WEMAILIT_SSO_MAX_PEOPLE` were created this way. With "require verified
//!    email" the token must say `email_verified: true`, and since that vouches
//!    only for the standard `email` claim, a configured claim other than `email`
//!    must hold the same address as `email` (`email_claim_unverified`).
//!
//!    **Administrators group.** When the provider has one, the token's `groups`
//!    claim gives the person the administrator role, or takes away a role it gave
//!    ([`apply_admin_group`]), before the second step is decided.
//!
//!    **Groups decide.** For a provider set to "Only People In A Group", before
//!    anything below: a token whose `groups` name neither the users group nor the
//!    administrators group is refused (`not_in_group`), and one without a list of
//!    groups too (`groups_missing`, shown on the provider's card). Someone linked
//!    loses their sessions through this provider and a role its group gave. The
//!    browser comes back to [`NO_ACCESS_PATH`]. Sessions through such a provider
//!    last [`super::auth::GROUPS_ABSOLUTE`] at most.
//!
//!    **Re-link.** Before that, when no link matches and the token's standard
//!    `email` claim (whatever claim the provider is set to read) is ASCII only,
//!    with `email_verified` exactly `true` (whatever "require verified email"
//!    says): if the person with that address holds an administrator's unexpired
//!    permission to re-link to this provider, recorded under its current issuer
//!    and client id ([`store::find_relink`]), that person signs in. The link is
//!    made and the permission used up (compare and delete) only in the
//!    transaction that opens the session, after every rule is checked again
//!    ([`store::complete_relink`]): now, or when the second step is done
//!    ([`super::two_step`]); recorded as `sso.relinked`. A sign-in whose second
//!    step is never done changes nothing.
//!
//!    **Added people.** For a provider set to "Only People An Administrator Has
//!    Added", a sign-in without a link (and without a re-link) is let in only
//!    with an invitation ([`super::sso_admin::add_person`]): the standard
//!    `email` claim, ASCII only as sent (whatever claim the provider is set to
//!    read), must equal the invitation's address, with `email_verified` exactly
//!    `true` unless the provider's "require verified email" is off, and the invitation must name the provider's issuer and client id
//!    as read in this transaction. The person (role user, the invitation's
//!    name) and the link are created in this transaction, within
//!    `WEMAILIT_SSO_MAX_PEOPLE`, as a provisional person that claims the
//!    invitation (compare and set). The session makes them a person and uses the
//!    invitation up (`store::finish_provisional`, recorded as
//!    `sso.person_joined`): now, or when the second step is done. Until then
//!    another identity finds the invitation claimed (`not_added`), the same
//!    identity continues as the same provisional person, and nothing else signs
//!    in to it (no password, no Mailbox Login, not on the administration pages).
//!    An abandoned, cancelled or expired pending sign-in leaves an orphan
//!    provisional person, deleted at the next callback or within a minute; the
//!    invitation is then usable again.
//!
//!    **Removed links.** Otherwise, an identity whose link an administrator
//!    removed is not created as a new person (`link_removed`), whatever
//!    address it now sends.
//! 6. Disabled people are refused; administrators unless the administrator
//!    setting allows single sign-on for them.
//! 7. [`super::two_step::open_after_first_step`] opens the session or a pending
//!    sign-in (second step after single sign-on as the administrator chose), then
//!    the browser goes to `/`.
//!
//! Every refusal sends the browser to `/?sso=failed` (the same for every cause,
//! except the groups rule above, which uses [`NO_ACCESS_PATH`]) and is recorded as `auth.sso_refused` with a reason class.

use axum::{
    extract::{Path, RawQuery, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use zeroize::Zeroizing;

use super::auth::session_cookie;
use super::extract::{clear_cookie, cookie, set_cookie, ClientIp, CookieSpec};
use super::two_step::{pending_cookie, FirstStepDone, Opened};
use crate::crypto::{ct_eq, hash_token, Token};
use crate::oidc::{jwt, Discovery, Flow, ProviderError, ProviderRef, Purpose, Starter};
use crate::settings::{
    is_ascii_email, normalize_email, NewPeoplePolicy, SsoProviderType, GOOGLE_ISSUER,
};
use crate::store::{
    self, NewAudit, Role, SessionKind, SsoCreateRefused, SsoIdentity, StoredProvider,
};
use crate::throttle::Scope;
use crate::AppState;

/// Where the browser goes after a successful sign-in.
pub const SIGNED_IN_PATH: &str = "/";
/// Where the browser goes after any refusal.
pub const FAILED_PATH: &str = "/?sso=failed";
/// Where someone comes back to whom the provider's groups do not let in.
pub const NO_ACCESS_PATH: &str = "/?sso=no_access";
/// The page a self-link comes back to (Settings → Sign-In Methods).
pub const SIGN_IN_METHODS_PATH: &str = "/settings/sign-in-methods";
/// The page of the window that confirmed it is you, which tells the page that
/// opened it and closes.
pub const CONFIRMED_PATH: &str = "/confirmed";
/// How much older than the start of a confirmation the sign-in at the provider
/// may look: whole seconds are rounded on both sides.
const ROUNDING_SECONDS: i64 = 5;
/// Longest query string read on the callback.
const MAX_QUERY: usize = 8 * 1024;

/// The sign-in flow cookie. `Lax`: it must come back on the provider's
/// cross-site top-level redirect to the callback. Only the callback reads it.
pub fn oidc_cookie(state: &AppState) -> CookieSpec {
    CookieSpec {
        name: if state.secure_cookies() {
            "__Host-wemailit_oidc"
        } else {
            "wemailit_oidc"
        },
        same_site: "Lax",
        secure: state.secure_cookies(),
    }
}

/// The redirect URI of a provider: from the configured public URL only.
pub fn redirect_uri(state: &AppState, slug: &str) -> Option<String> {
    state
        .public_origin()
        .map(|o| format!("{}/auth/oidc/{slug}/callback", o.trim_end_matches('/')))
}

fn see_other(location: &str, cookies: Vec<HeaderValue>) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    let h = res.headers_mut();
    h.insert(
        header::LOCATION,
        HeaderValue::from_str(location).unwrap_or(HeaderValue::from_static(FAILED_PATH)),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for c in cookies {
        h.append(header::SET_COOKIE, c);
    }
    res
}

/// A refusal: recorded (reason class only, never provider text or tokens), and
/// the browser goes to [`FAILED_PATH`] with the flow cookie cleared.
async fn refuse(
    state: &AppState,
    ip_text: &str,
    slug: &str,
    reason: &'static str,
    email: Option<&str>,
) -> Response {
    let path = match reason {
        NOT_IN_GROUP | GROUPS_MISSING => NO_ACCESS_PATH,
        _ => FAILED_PATH,
    };
    tracing::info!(provider = slug, reason, "single sign-on refused");
    let now = state.clock().now();
    let target = super::auth::audit_target(&match email {
        Some(e) => format!("{slug}: {reason}: {e}"),
        None => format!("{slug}: {reason}"),
    });
    let details = serde_json::json!({ "provider": slug, "reason": reason, "target": target });
    let ip = ip_text.to_owned();
    let result = state
        .db()
        .call(move |c| {
            store::audit_coalesced(
                c,
                &NewAudit {
                    actor_user_id: None,
                    actor: store::ANONYMOUS_ACTOR,
                    action: "auth.sso_refused",
                    client_ip: Some(&ip),
                    details,
                },
                &target,
                now,
            )
        })
        .await;
    if let Err(e) = result {
        tracing::error!(error = %e, "cannot record a single sign-on refusal");
    }
    see_other(path, vec![clear_cookie(oidc_cookie(state))])
}

fn throttled(state: &AppState, ip: std::net::IpAddr) -> bool {
    let limit = state.throttle().policies.sso_ip_requests;
    state
        .throttle()
        .hit_ip(Scope::SsoIpRequests, ip, limit, state.clock().now())
        .is_err()
}

fn provider_ref(p: &StoredProvider) -> ProviderRef<'_> {
    ProviderRef {
        id: &p.public_id,
        issuer: &p.issuer,
        private_network: p.private_network,
    }
}

/// The provider for `slug` when single sign-on can be used with it now.
async fn usable_provider(state: &AppState, slug: &str) -> Result<StoredProvider, &'static str> {
    let slug = slug.to_owned();
    let found = state
        .db()
        .call(move |c| {
            let completed = store::setup_completed(c)?;
            let on = store::sign_in(c)?.is_some_and(|s| s.sso_enabled);
            let p = store::providers(c)?.into_iter().find(|p| p.slug == slug);
            let secret = match &p {
                Some(p) => store::secret_exists(c, &store::sso_secret_name(&p.public_id))?,
                None => false,
            };
            Ok((completed, on, p, secret))
        })
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "single sign-on: database error");
            "internal"
        })?;
    match found {
        (false, ..) => Err("setup_required"),
        (_, false, ..) => Err("method_disabled"),
        (_, _, None, _) => Err("unknown_provider"),
        (_, _, Some(_), false) => Err("no_client_secret"),
        (_, _, Some(p), true) => Ok(p),
    }
}

/// Start single sign-on with one provider: sends the browser to the provider.
pub async fn start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Response {
    let ip_text = ip.to_string();
    let slug: String = slug.chars().take(64).collect();
    if throttled(&state, ip) {
        return see_other(FAILED_PATH, Vec::new());
    }
    // Only the sign-in page (or the address typed or bookmarked) starts single
    // sign-on: a link or form on another site must not sign the visitor in as
    // someone else, nor replace their session. Browsers that send no
    // `Sec-Fetch-Site` are let through.
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"cross-site"))
    {
        return refuse(&state, &ip_text, &slug, "cross_site_start", None).await;
    }
    let now = state.clock().now();
    let p = match usable_provider(&state, &slug).await {
        Ok(p) => p,
        Err(reason) => return refuse(&state, &ip_text, &slug, reason, None).await,
    };
    match begin(&state, &p, ip, Purpose::SignIn, now).await {
        Ok((url, flow_cookie)) => see_other(&url, vec![flow_cookie]),
        Err(reason) => refuse(&state, &ip_text, &slug, reason, None).await,
    }
}

/// Stores a new [`Flow`] with `p` for `purpose` and returns the provider's
/// authorization URL and the flow cookie to set. Unless it is a sign-in, the
/// provider is asked to have the person sign in again.
///
/// # Errors
///
/// The reason class of a refusal.
async fn begin(
    state: &AppState,
    p: &StoredProvider,
    ip: std::net::IpAddr,
    purpose: Purpose,
    now: i64,
) -> Result<(String, HeaderValue), &'static str> {
    let Some(redirect) = redirect_uri(state, &p.slug) else {
        tracing::warn!("single sign-on needs WEMAILIT_PUBLIC_URL for its redirect URL");
        return Err("no_public_url");
    };
    let d = match state.oidc().discovery(&provider_ref(p), now).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(provider = %p.slug, error = %e, "single sign-on: discovery failed");
            return Err(e.reason());
        }
    };
    let (Ok(flow), Ok(token)) = (
        Flow::new(
            &p.public_id,
            &p.issuer,
            &p.client_id,
            &crate::net::throttle_key(ip),
            now,
        ),
        Token::generate(),
    ) else {
        return Err("internal");
    };
    let again = purpose != Purpose::SignIn;
    let confirming = matches!(purpose, Purpose::Confirm(_));
    let flow = flow.for_purpose(purpose);
    let mut url = d.authorization_endpoint.clone();
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &p.client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("scope", &p.scopes.join(" "))
        .append_pair("state", &flow.state)
        .append_pair("nonce", &flow.nonce)
        .append_pair("code_challenge", &flow.challenge())
        .append_pair("code_challenge_method", "S256");
    if again {
        // Linking and confirming take the provider account the browser comes
        // back with, so the provider asks who that is instead of using a session
        // somebody else may have left there. Google knows no `login`: it asks for the account.
        let prompt = if p.issuer == GOOGLE_ISSUER {
            "select_account"
        } else {
            "login"
        };
        url.query_pairs_mut().append_pair("prompt", prompt);
        // With `max_age` a provider must say when the person signed in.
        // Authentik always does, and reads `max_age=0` as a second `login`.
        if confirming && p.provider_type != SsoProviderType::Authentik {
            url.query_pairs_mut().append_pair("max_age", "0");
        }
    }
    if !state.oidc().flows().put(token.hash, flow, now) {
        return Err("busy");
    }
    Ok((
        url.as_str().to_owned(),
        set_cookie(oidc_cookie(state), &token.value, crate::oidc::FLOW_SECONDS),
    ))
}

/// Starts linking the signed-in person's own identity at `p` (Settings →
/// Sign-In Methods; the caller checked the session, the proof and the rules):
/// the provider's URL for the browser, and the flow cookie.
///
/// # Errors
///
/// The reason class when the flow cannot start.
pub(super) async fn begin_self_link(
    state: &AppState,
    p: &StoredProvider,
    ip: std::net::IpAddr,
    link: Starter,
) -> Result<(String, HeaderValue), &'static str> {
    begin(state, p, ip, Purpose::Link(link), state.clock().now()).await
}

/// Starts "Confirm It Is You" at `p`, the provider of the signed-in person's
/// session: the provider's URL for a window of its own, and the flow cookie.
///
/// # Errors
///
/// The reason class when the flow cannot start.
pub(super) async fn begin_confirm(
    state: &AppState,
    p: &StoredProvider,
    ip: std::net::IpAddr,
    starter: Starter,
) -> Result<(String, HeaderValue), &'static str> {
    begin(state, p, ip, Purpose::Confirm(starter), state.clock().now()).await
}

/// Where the window of a confirmation comes back to, with how it ended.
fn confirmed_path(result: &str) -> String {
    format!("{CONFIRMED_PATH}?result={result}")
}

/// When the person signed in at the provider, on this server's clock: the ID
/// token's `auth_time`, by its age when the token was issued (so the two clocks
/// may differ). `None` when the provider does not say, or says nonsense.
fn signed_in_at_provider(claims: &serde_json::Map<String, Value>, now: i64) -> Option<i64> {
    let time = |name: &str| claims.get(name).and_then(Value::as_i64);
    let age = time("iat")?.checked_sub(time("auth_time")?)?;
    (age >= -jwt::LEEWAY).then(|| now.saturating_sub(age.max(0)))
}

/// The provider's text-free answer to a self-link, on Settings → Sign-In
/// Methods: `linked`, or `link_failed` with a reason class the page explains.
fn self_link_path(why: Option<&str>) -> String {
    match why {
        None => format!("{SIGN_IN_METHODS_PATH}?sso=linked"),
        Some(why) => format!("{SIGN_IN_METHODS_PATH}?sso=link_failed&why={why}"),
    }
}

/// The callback's query: `code` and `state`, or `error`. A parameter given twice
/// makes the query unusable.
#[derive(Default)]
struct Answer {
    code: Option<Zeroizing<String>>,
    state: Option<Zeroizing<String>>,
    error: bool,
    duplicate: bool,
}

fn parse_answer(query: Option<&str>) -> Answer {
    let mut a = Answer::default();
    let Some(q) = query.filter(|q| q.len() <= MAX_QUERY) else {
        return a;
    };
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        let slot = match k.as_ref() {
            "code" => &mut a.code,
            "state" => &mut a.state,
            "error" => {
                a.error = true;
                continue;
            }
            _ => continue,
        };
        if slot.is_some() {
            a.duplicate = true;
        }
        *slot = Some(Zeroizing::new(v.into_owned()));
    }
    a
}

/// What the ID token says about the person.
struct Person {
    subject: String,
    /// The address in the provider's configured claim, normalised.
    email: Option<String>,
    /// `email_verified` says `true` (the JSON value or the string some providers
    /// send). It vouches for the standard `email` claim only.
    email_verified: bool,
    /// The configured claim's address is vouched for: `email_verified` is true
    /// and the `email` claim holds the same address (trivially when the
    /// configured claim is `email`).
    configured_email_verified: bool,
    /// The address a re-link may use: the standard `email` claim, normalised and
    /// ASCII only, with `email_verified` exactly the JSON value `true`, whatever
    /// claim the provider is set to read and whatever its "require verified
    /// email" says.
    relink_email: Option<String>,
    /// The standard `email` claim, ASCII only exactly as sent, normalised,
    /// verified or not, whatever claim the provider is set to read: for a
    /// self-link and an invitation ("Add Person").
    ascii_email: Option<String>,
    /// `email_verified` is exactly the JSON value `true`.
    email_verified_exactly: bool,
    name: String,
}

fn person(claims: &serde_json::Map<String, Value>, email_claim: &str) -> Person {
    let s = |k: &str| claims.get(k).and_then(Value::as_str);
    let email = s(email_claim).and_then(normalize_email);
    let standard_email = s("email").and_then(normalize_email);
    let email_verified_exactly = matches!(claims.get("email_verified"), Some(Value::Bool(true)));
    let email_verified = email_verified_exactly || s("email_verified") == Some("true");
    let configured_email_verified =
        email_verified && email.is_some() && email.as_deref() == standard_email.as_deref();
    let relink_email = standard_email.filter(|e| email_verified_exactly && is_ascii_email(e));
    let ascii_email = s("email")
        .filter(|e| e.is_ascii())
        .and_then(normalize_email)
        .filter(|e| is_ascii_email(e));
    let name: String = s("name")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect::<String>()
        .trim()
        .to_owned();
    let name = if name.is_empty() {
        email
            .as_deref()
            .and_then(|e| e.split('@').next())
            .unwrap_or("Single Sign-On")
            .to_owned()
    } else {
        name
    };
    Person {
        subject: s("sub").unwrap_or_default().to_owned(),
        email,
        email_verified,
        configured_email_verified,
        relink_email,
        ascii_email,
        email_verified_exactly,
        name,
    }
}

/// The claim that lists the person's groups. Authentik sends it with the
/// `profile` scope; for other providers an administrator adds it there.
const GROUPS_CLAIM: &str = "groups";

/// Whether the ID token says the person is in `group`: a list of names, or one
/// name, compared exactly. A missing claim, or any other shape, says they are not.
fn in_group(claims: &serde_json::Map<String, Value>, group: &str) -> bool {
    match claims.get(GROUPS_CLAIM) {
        Some(Value::Array(names)) => names.iter().any(|n| n.as_str() == Some(group)),
        Some(Value::String(name)) => name == group,
        _ => false,
    }
}

/// The reason class of someone in neither of the groups that let people in.
const NOT_IN_GROUP: &str = "not_in_group";
/// The reason class of a sign-in without a list of groups where groups decide.
const GROUPS_MISSING: &str = "groups_missing";

/// Why the provider's groups do not let this sign-in in, when they decide
/// ([`NewPeoplePolicy::GroupMembers`]): being in the users group or in the
/// administrators group is enough. No list at all lets nobody in.
fn group_refusal(
    prov: &StoredProvider,
    claims: &serde_json::Map<String, Value>,
) -> Option<&'static str> {
    if prov.new_people != NewPeoplePolicy::GroupMembers {
        return None;
    }
    if !matches!(
        claims.get(GROUPS_CLAIM),
        Some(Value::Array(_) | Value::String(_))
    ) {
        return Some(GROUPS_MISSING);
    }
    let member = [&prov.users_group, &prov.admin_group]
        .into_iter()
        .flatten()
        .any(|g| in_group(claims, g));
    (!member).then_some(NOT_IN_GROUP)
}

/// The administrators group rule, at every sign-in through `prov` (in its
/// transaction): someone in the group becomes an administrator, and someone who
/// is one only through this provider's group and has left it is a person again.
/// To let people keep the role after they leave the group, remove the second
/// half. Returns the person as they are now.
fn apply_admin_group(
    tx: &wemailit_sql::Conn,
    user: store::User,
    prov: &StoredProvider,
    claims: &serde_json::Map<String, Value>,
    ip: &str,
    now: i64,
) -> anyhow::Result<store::User> {
    let member = prov
        .admin_group
        .as_deref()
        .is_some_and(|g| in_group(claims, g));
    let through_group = user.sso_admin_provider.as_deref() == Some(prov.public_id.as_str());
    let action = if member && user.role == Role::User {
        if !store::give_group_administrator(tx, user.id, &prov.public_id, now)? {
            return Ok(user);
        }
        "sso.administrator_given"
    } else if through_group && !member {
        store::take_group_administrators(tx, &prov.public_id, Some(user.id))?;
        "sso.administrator_taken"
    } else {
        return Ok(user);
    };
    store::audit(
        tx,
        &NewAudit {
            actor_user_id: Some(user.id),
            actor: &user.email,
            action,
            client_ip: Some(ip),
            details: serde_json::json!({
                "provider": prov.slug,
                "target": user.email,
                "targetId": user.public_id,
            }),
        },
        now,
    )?;
    store::user_by_id(tx, user.id)?.ok_or_else(|| anyhow::anyhow!("the person signing in is gone"))
}

/// Validates the ID token, refreshing the keys once for an unknown `kid`.
async fn validate(
    state: &AppState,
    p: &StoredProvider,
    d: &Discovery,
    id_token: &str,
    nonce: &str,
    now: i64,
) -> Result<serde_json::Map<String, Value>, &'static str> {
    let pref = provider_ref(p);
    let expected = jwt::Expected {
        issuer: &d.issuer,
        client_id: &p.client_id,
        nonce,
        now,
    };
    let keys = state
        .oidc()
        .keys(&pref, d, None, now)
        .await
        .map_err(|e| e.reason())?;
    match jwt::verify(id_token, &keys, &expected) {
        Err(jwt::TokenError::UnknownKey) => {
            let kid = jwt::header_kid(id_token);
            let keys = state
                .oidc()
                .keys(&pref, d, kid.as_deref(), now)
                .await
                .map_err(|e| e.reason())?;
            jwt::verify(id_token, &keys, &expected).map_err(jwt::TokenError::as_str)
        }
        other => other.map_err(jwt::TokenError::as_str),
    }
}

enum Outcome {
    Opened(Opened),
    /// The reason class, and the address the token named (for the audit log).
    Refused(&'static str, Option<String>),
}

/// The provider's answer: finish single sign-on.
#[allow(clippy::too_many_lines)] // the steps in the module docs, in order
pub async fn callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(slug): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let ip_text = ip.to_string();
    let slug: String = slug.chars().take(64).collect();
    if throttled(&state, ip) {
        return see_other(FAILED_PATH, vec![clear_cookie(oidc_cookie(&state))]);
    }
    let now = state.clock().now();
    // Single use: the record is gone from here on, whatever happens next.
    let flow = cookie(&headers, oidc_cookie(&state).name)
        .and_then(|t| state.oidc().flows().take(&hash_token(&t), now));
    let answer = parse_answer(query.as_deref());
    let Some(flow) = flow else {
        return refuse(&state, &ip_text, &slug, "state_invalid", None).await;
    };
    let failed_path = match flow.purpose {
        Purpose::SignIn => None,
        Purpose::Link(_) => Some(self_link_path(Some("failed"))),
        Purpose::Confirm(_) => Some(confirmed_path("failed")),
    };
    let res = finish(&state, &ip_text, &slug, answer, flow, &headers, now).await;
    let Some(failed_path) = failed_path else {
        return res;
    };
    // A self-link or a confirmation that failed before the person was known
    // comes back to its own page too, with the general reason.
    let failed = res
        .headers()
        .get(header::LOCATION)
        .is_some_and(|l| l.as_bytes() == FAILED_PATH.as_bytes());
    if !failed {
        return res;
    }
    let mut res = res;
    if let Ok(v) = HeaderValue::from_str(&failed_path) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

/// The callback after the flow was taken (steps 2 to 7 of the module docs).
#[allow(clippy::too_many_lines)] // the steps in the module docs, in order
async fn finish(
    state: &AppState,
    ip_text: &str,
    slug: &str,
    answer: Answer,
    flow: Flow,
    headers: &HeaderMap,
    now: i64,
) -> Response {
    let (state, ip_text, slug) = (state.clone(), ip_text.to_owned(), slug.to_owned());
    let p = match usable_provider(&state, &slug).await {
        Ok(p) if p.public_id == flow.provider_id => p,
        Ok(_) => return refuse(&state, &ip_text, &slug, "state_invalid", None).await,
        Err(reason) => return refuse(&state, &ip_text, &slug, reason, None).await,
    };
    if p.issuer != flow.issuer || p.client_id != flow.client_id {
        return refuse(&state, &ip_text, &slug, "settings_changed", None).await;
    }
    if answer.error {
        return refuse(&state, &ip_text, &slug, "provider_error", None).await;
    }
    let state_ok = !answer.duplicate
        && answer
            .state
            .as_ref()
            .is_some_and(|s| ct_eq(s.as_bytes(), flow.state.as_bytes()));
    if !state_ok {
        return refuse(&state, &ip_text, &slug, "state_invalid", None).await;
    }
    let Some(code) = answer.code.filter(|c| !c.is_empty() && c.len() <= 4096) else {
        return refuse(&state, &ip_text, &slug, "provider_error", None).await;
    };
    let Some(redirect) = redirect_uri(&state, &p.slug) else {
        return refuse(&state, &ip_text, &slug, "no_public_url", None).await;
    };

    // The client secret, opened only for the token request.
    let name = store::sso_secret_name(&p.public_id);
    let sealed = {
        let name = name.clone();
        state.db().call(move |c| store::get_secret(c, &name)).await
    };
    let secret = match sealed {
        Ok(Some(sealed)) => match state.keys().open(&name, &sealed) {
            Ok(plain) => match String::from_utf8(plain.to_vec()) {
                Ok(s) => Zeroizing::new(s),
                Err(_) => return refuse(&state, &ip_text, &slug, "internal", None).await,
            },
            Err(_) => return refuse(&state, &ip_text, &slug, "internal", None).await,
        },
        _ => return refuse(&state, &ip_text, &slug, "no_client_secret", None).await,
    };

    let pref = provider_ref(&p);
    let d = match state.oidc().discovery(&pref, now).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(provider = %p.slug, error = %e, "single sign-on: discovery failed");
            return refuse(&state, &ip_text, &slug, e.reason(), None).await;
        }
    };
    let exchanged = state
        .oidc()
        .exchange(
            &pref,
            &d,
            &crate::oidc::Exchange {
                code: &code,
                verifier: &flow.verifier,
                redirect_uri: &redirect,
                client_id: &p.client_id,
                client_secret: &secret,
            },
        )
        .await;
    drop(secret);
    let id_token = match exchanged {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(provider = %p.slug, error = %e, "single sign-on: token request failed");
            let reason = match e {
                ProviderError::Fetch(crate::oidc::http::FetchError::Status(_)) => "code_refused",
                other => other.reason(),
            };
            return refuse(&state, &ip_text, &slug, reason, None).await;
        }
    };
    let claims = match validate(&state, &p, &d, &id_token, &flow.nonce, now).await {
        Ok(c) => c,
        Err(reason) => {
            tracing::warn!(provider = %p.slug, reason, "single sign-on: ID token refused");
            return refuse(&state, &ip_text, &slug, reason, None).await;
        }
    };
    drop(id_token);
    match flow.purpose.clone() {
        Purpose::SignIn => {}
        Purpose::Link(link) => {
            return finish_self_link(&state, &ip_text, headers, &flow, link, &claims, now).await
        }
        Purpose::Confirm(starter) => {
            return finish_confirm(&state, &ip_text, headers, &flow, starter, claims, now).await
        }
    }
    // Find (or create) the person and open the session, in one transaction.
    let Ok(public_id) = super::admin::new_public_id() else {
        return refuse(&state, &ip_text, &slug, "internal", None).await;
    };
    let first = FirstStepDone::from_request(
        &state,
        headers,
        SessionKind::Standard,
        &store::session_method_sso(&p.public_id),
        None,
        ip_text.clone(),
    )
    .with_provider_auth_at(signed_in_at_provider(&claims, now));
    let st = state.clone();
    let max_people = state.oidc().options().max_people;
    let ip_for_tx = ip_text.clone();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            // Abandoned first sign-ins of added people release their invitation
            // claims first, so the invitation is usable again here.
            store::delete_orphan_provisional_people(&tx, now)?;
            // The settings again, inside the transaction: everything above ran on
            // a copy read before the provider was asked. The flow must still name
            // the provider as it is now, with single sign-on on.
            let settings = store::sign_in(&tx)?;
            let prov = store::providers(&tx)?
                .into_iter()
                .find(|x| x.public_id == flow.provider_id);
            let Some(prov) = prov.filter(|x| {
                settings.as_ref().is_some_and(|s| s.sso_enabled)
                    && x.issuer == flow.issuer
                    && x.client_id == flow.client_id
            }) else {
                return Ok(Outcome::Refused("settings_changed", None));
            };
            let allow_admins = settings.is_some_and(|s| s.sso_allow_administrators);
            let who = person(&claims, &prov.email_claim);
            let refused = |reason| Ok(Outcome::Refused(reason, who.email.clone()));
            let id = SsoIdentity {
                provider_id: &prov.public_id,
                issuer: &prov.issuer,
                client_id: &prov.client_id,
                subject: &who.subject,
            };
            let linked = store::sso_identity_user(&tx, &id)?;
            // No link: a permission to re-link, by the verified `email` claim
            // only. Nothing is linked or used up here; that happens with the
            // session (now, or after the second step).
            let relink = match (&linked, &who.relink_email) {
                (None, Some(email)) => store::find_relink(&tx, &id, email, now)?,
                _ => None,
            };
            // Where the provider's groups decide: whoever is in none of them does
            // not get in, and what they still have through this provider ends (its
            // sessions, and the role its administrators group gave).
            if prov.new_people == NewPeoplePolicy::GroupMembers {
                let refusal = group_refusal(&prov, &claims);
                let missing = (refusal == Some(GROUPS_MISSING)).then_some(now);
                store::set_groups_missing(&tx, &prov.public_id, missing)?;
                if let Some(reason) = refusal {
                    if let Some(user) = linked {
                        store::delete_user_method_sessions(
                            &tx,
                            user.id,
                            &store::session_method_sso(&prov.public_id),
                        )?;
                        apply_admin_group(&tx, user, &prov, &claims, &ip_for_tx, now)?;
                    }
                    tx.commit()?;
                    return refused(reason);
                }
            }
            let mut added = false;
            let (user, created, relink) = if let Some((user, r)) = relink {
                (user, false, Some(r))
            } else if let Some(user) = linked {
                (user, false, None)
            } else if prov.new_people == NewPeoplePolicy::AdministratorAddedOnly {
                // Only people an administrator added: their invitation, by the
                // `email` claim only (whatever claim the provider is set to read),
                // verified unless the provider's "require verified email" is off,
                // under the provider's issuer and client id as they are
                // now (read again above, in this transaction). The person and the
                // link are created provisional and claim the invitation (compare
                // and set: a second sign-in finds it claimed). Only the session
                // makes them a person and uses the invitation up, now or after
                // the second step (`store::finish_provisional`); an abandoned or
                // refused sign-in leaves the invitation usable again.
                let Some(email) = &who.ascii_email else {
                    return refused("not_added");
                };
                if prov.require_verified_email && !who.email_verified_exactly {
                    return refused("not_added");
                }
                let Some(invitation) = store::find_sso_invitation(&tx, &id, email, now)? else {
                    return refused("not_added");
                };
                match store::create_sso_user(
                    &tx,
                    &id,
                    &public_id,
                    &invitation.email,
                    &invitation.name,
                    max_people,
                    true,
                    now,
                )? {
                    Ok(user) => {
                        if !store::claim_sso_invitation(&tx, &invitation.public_id, user.id)? {
                            anyhow::bail!("an invitation found in this transaction is claimed");
                        }
                        added = true;
                        (user, true, None)
                    }
                    Err(SsoCreateRefused::EmailTaken) => return refused("account_exists"),
                    Err(SsoCreateRefused::Limit) => return refused("people_limit"),
                }
            } else if store::sso_identity_removed(&tx, &id)? {
                // An administrator removed this identity's link: it does not come
                // back as a new person. Only a new link of the identity (a used
                // re-link permission, an added person) clears this.
                return refused("link_removed");
            } else {
                let Some(email) = &who.email else {
                    return refused("email_missing");
                };
                if !is_ascii_email(email) {
                    return refused("email_not_ascii");
                }
                if prov.require_verified_email {
                    if !who.email_verified {
                        return refused("email_unverified");
                    }
                    // `email_verified` vouches for the `email` claim only.
                    if !who.configured_email_verified {
                        return refused("email_claim_unverified");
                    }
                }
                match store::create_sso_user(
                    &tx, &id, &public_id, email, &who.name, max_people, false, now,
                )? {
                    Ok(user) => (user, true, None),
                    Err(SsoCreateRefused::EmailTaken) => return refused("account_exists"),
                    Err(SsoCreateRefused::Limit) => return refused("people_limit"),
                }
            };
            if user.disabled {
                return refused("disabled");
            }
            // Not with a re-link that still waits for its second step: the
            // link is not theirs yet. The next sign-in decides.
            let user = if relink.is_none() {
                apply_admin_group(&tx, user, &prov, &claims, &ip_for_tx, now)?
            } else {
                user
            };
            // An administrator through this provider's own group needs no
            // "Allow Administrators"; every other administrator does.
            if user.role == Role::Administrator
                && !allow_admins
                && user.sso_admin_provider.as_deref() != Some(prov.public_id.as_str())
            {
                return refused("administrator");
            }
            if relink.is_none() {
                store::touch_sso_identity(&tx, &id, now)?;
            }
            // A provisional person signing in again with the same identity (a
            // second browser) continues their joining like the first sign-in,
            // while their claim lasts; once it is gone (cancelled, withdrawn by a
            // provider change, or past the invitation's expiry plus
            // `store::CLAIM_GRACE_SECONDS`, however often they sign in again) the
            // person goes and the sign-in is refused.
            if user.provisional && !store::has_invitation_claim(&tx, user.id, now)? {
                store::delete_provisional_person(&tx, user.id)?;
                tx.commit()?;
                return refused("not_added");
            }
            // Which mailbox is theirs is decided later, when they look at their
            // mail (`sso_mail`): only for the account linked to them then.
            let verified = who.email_verified && who.configured_email_verified;
            let address = who.email.as_deref().filter(|e| is_ascii_email(e));
            store::sso_mail::record_sign_in(&tx, user.id, &id, address, verified, now)?;
            let added = added || user.provisional;
            let relinked = relink.is_some();
            let opened = super::two_step::open_after_first_step(
                &tx,
                st.keys(),
                &user,
                &first.with_relink(relink),
                serde_json::json!({
                    "method": "single_sign_on",
                    "provider": prov.slug,
                    "personCreated": created,
                    "relinked": relinked,
                    "added": added,
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Outcome::Opened(opened))
        })
        .await;
    match outcome {
        Ok(Outcome::Opened(opened)) => signed_in(&state, opened),
        Ok(Outcome::Refused(reason, email)) => {
            refuse(&state, &ip_text, &slug, reason, email.as_deref()).await
        }
        Err(e) => {
            tracing::error!(error = %e, "single sign-on: database error");
            refuse(&state, &ip_text, &slug, "internal", None).await
        }
    }
}

/// How a self-link ended, inside its transaction.
enum LinkOutcome {
    /// Linked (`new`: now; otherwise it already was).
    Linked {
        user: store::User,
        slug: String,
        new: bool,
    },
    /// Refused: the reason class for the audit log, the class the page shows,
    /// and the person when known.
    Refused(&'static str, &'static str, Option<store::User>),
}

/// Finishes a self-link (Settings → Sign-In Methods, decisions 20, 21 and 23):
/// the same browser session that started it must still be there, a live
/// WeMailIt-password session of the same person; the provider must be
/// unchanged; administrators only while the administrator setting allows
/// single sign-on for them; the token's standard `email` claim, ASCII only,
/// must be the person's WeMailIt address (with `email_verified` exactly `true`
/// only when an administrator removed their link before);
/// the identity must not be anybody else's (nor removed from somebody else),
/// and the person must have no other link to the provider. Never creates a
/// person, never opens a session.
async fn finish_self_link(
    state: &AppState,
    ip_text: &str,
    headers: &HeaderMap,
    flow: &Flow,
    link: Starter,
    claims: &serde_json::Map<String, Value>,
    now: i64,
) -> Response {
    // The browser that comes back must carry the session that started it.
    let same_browser = cookie(headers, session_cookie(state).name)
        .is_some_and(|t| ct_eq(&hash_token(&t), &link.session));
    let flow = flow.clone();
    let claims = claims.clone();
    let ip = ip_text.to_owned();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let outcome = decide_self_link(&tx, &link, same_browser, &flow, &claims, now)?;
            // Everything is recorded with the person, when known: a refusal
            // with its reason class only (never the provider's address).
            let (user, action, details) = match &outcome {
                LinkOutcome::Linked { user, slug, new } => (
                    Some(user),
                    "sso.self_linked",
                    serde_json::json!({ "provider": slug, "alreadyLinked": !new }),
                ),
                LinkOutcome::Refused(reason, _, user) => (
                    user.as_ref(),
                    "sso.self_link_refused",
                    serde_json::json!({ "provider": flow.provider_id, "reason": reason }),
                ),
            };
            if let Some(user) = user {
                store::audit(
                    &tx,
                    &NewAudit {
                        actor_user_id: Some(user.id),
                        actor: &user.email,
                        action,
                        client_ip: Some(&ip),
                        details,
                    },
                    now,
                )?;
            }
            tx.commit()?;
            Ok(outcome)
        })
        .await;
    let cookies = vec![clear_cookie(oidc_cookie(state))];
    match outcome {
        Ok(LinkOutcome::Linked { .. }) => see_other(&self_link_path(None), cookies),
        Ok(LinkOutcome::Refused(reason, why, _)) => {
            tracing::info!(reason, "single sign-on self-link refused");
            see_other(&self_link_path(Some(why)), cookies)
        }
        Err(e) => {
            tracing::error!(error = %e, "single sign-on self-link: database error");
            see_other(&self_link_path(Some("failed")), cookies)
        }
    }
}

/// The rules of [`finish_self_link`], in its transaction; links when they hold.
fn decide_self_link(
    tx: &wemailit_sql::Conn,
    link: &Starter,
    same_browser: bool,
    flow: &Flow,
    claims: &serde_json::Map<String, Value>,
    now: i64,
) -> anyhow::Result<LinkOutcome> {
    let session = if same_browser {
        store::live_session_passive(tx, &link.session, now)?
    } else {
        None
    };
    let Some(session) = session.filter(|s| {
        s.user.id == link.user_id
            && s.kind == SessionKind::Standard
            && s.method == store::SESSION_METHOD_LOCAL
            && !s.user.disabled
    }) else {
        // Recorded with the person who started it (security review L7), even
        // though the session that comes back is not theirs any more.
        let starter = store::user_by_id(tx, link.user_id)?;
        return Ok(LinkOutcome::Refused("session_changed", "failed", starter));
    };
    let user = session.user;
    let refused = |reason, why| Ok(LinkOutcome::Refused(reason, why, Some(user.clone())));
    let settings = store::sign_in(tx)?;
    let prov = store::providers(tx)?
        .into_iter()
        .find(|x| x.public_id == flow.provider_id);
    let Some(prov) = prov.filter(|x| {
        settings.as_ref().is_some_and(|s| s.sso_enabled)
            && x.issuer == flow.issuer
            && x.client_id == flow.client_id
    }) else {
        return refused("settings_changed", "failed");
    };
    if user.role == Role::Administrator && !settings.is_some_and(|s| s.sso_allow_administrators) {
        return refused("administrator", "administrator");
    }
    // Security review M2: checked again here, in the transaction that links.
    if prov.new_people == NewPeoplePolicy::AdministratorAddedOnly {
        return refused("not_added", "not_added");
    }
    // Linked, they could not sign in with it, and Mailbox Login would stop too.
    if let Some(reason) = group_refusal(&prov, claims) {
        return refused(reason, "no_access");
    }
    if !store::links::self_link_allowed_after_removal(
        tx,
        user.id,
        &prov.public_id,
        &prov.issuer,
        &prov.client_id,
        now,
    )? {
        return refused("administrator_removed", "removed");
    }
    let who = person(claims, &prov.email_claim);
    if who.subject.is_empty() {
        return refused("subject_missing", "failed");
    }
    // The address must be theirs, but the provider need not say it is verified
    // (Authentik says `false` for everybody since 2025.10): they proved this
    // account with its password and the other by signing in to it, so the address
    // only catches a sign-in with the wrong provider account. Whoever may link
    // again after an administrator removed their link still needs it verified,
    // like every other re-link.
    let Some(email) = who.ascii_email.as_deref() else {
        return refused("email_missing", "mismatch");
    };
    if normalize_email(&user.email).as_deref() != Some(email) {
        return refused("email_mismatch", "mismatch");
    }
    if !who.email_verified_exactly
        && store::links::removed_by_administrator(tx, user.id, &prov.public_id)?
    {
        return refused("email_unverified", "unverified");
    }
    let id = SsoIdentity {
        provider_id: &prov.public_id,
        issuer: &prov.issuer,
        client_id: &prov.client_id,
        subject: &who.subject,
    };
    match store::sso_identity_user(tx, &id)? {
        Some(owner) if owner.id == user.id => {
            return Ok(LinkOutcome::Linked {
                user,
                slug: prov.slug,
                new: false,
            })
        }
        // Somebody else's identity: the same neutral answer as a removed one,
        // whoever it belongs to.
        Some(_) => return refused("identity_taken", "taken"),
        None => {}
    }
    if store::links::identity_removed_from_another(tx, &id, user.id)? {
        return refused("identity_taken", "taken");
    }
    if store::links::own_sso_links(tx, user.id)?
        .iter()
        .any(|l| l.provider_id == prov.public_id)
    {
        return refused("already_linked", "failed");
    }
    store::links::insert_self_link(tx, user.id, &id, now)?;
    Ok(LinkOutcome::Linked {
        user,
        slug: prov.slug,
        new: true,
    })
}

/// Finishes "Confirm It Is You" at the provider: the same browser session that
/// started it must still be there, a live session of the same person signed in
/// with this same, unchanged provider; the identity that signed in must be that
/// person's, still let in by the provider's groups; and the provider must say the
/// sign-in happened after the confirmation started. Then the session is confirmed
/// as with a password. Never opens a session, never links anything.
async fn finish_confirm(
    state: &AppState,
    ip_text: &str,
    headers: &HeaderMap,
    flow: &Flow,
    starter: Starter,
    claims: serde_json::Map<String, Value>,
    now: i64,
) -> Response {
    let same_browser = cookie(headers, session_cookie(state).name)
        .is_some_and(|t| ct_eq(&hash_token(&t), &starter.session));
    let flow = flow.clone();
    let ip = ip_text.to_owned();
    let outcome = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let refused =
                decide_confirm(&tx, &starter, same_browser, &flow, &claims, &ip, now)?;
            if refused.is_none() {
                store::set_session_confirmed_until(
                    &tx,
                    &starter.session,
                    now + crate::two_step::CONFIRM_SECONDS,
                )?;
            }
            if let Some(user) = store::user_by_id(&tx, starter.user_id)? {
                let (action, details) = match refused {
                    None => (
                        "account.confirmed",
                        serde_json::json!({ "with": "single_sign_on", "provider": flow.provider_id }),
                    ),
                    Some((reason, _)) => (
                        "account.confirm_refused",
                        serde_json::json!({ "provider": flow.provider_id, "reason": reason }),
                    ),
                };
                store::audit(
                    &tx,
                    &NewAudit {
                        actor_user_id: Some(user.id),
                        actor: &user.email,
                        action,
                        client_ip: Some(&ip),
                        details,
                    },
                    now,
                )?;
            }
            tx.commit()?;
            Ok(refused)
        })
        .await;
    let result = match outcome {
        Ok(None) => "confirmed",
        Ok(Some((reason, result))) => {
            tracing::info!(reason, "confirming at the sign-in provider refused");
            result
        }
        Err(e) => {
            tracing::error!(error = %e, "confirming at the sign-in provider: database error");
            "failed"
        }
    };
    see_other(
        &confirmed_path(result),
        vec![clear_cookie(oidc_cookie(state))],
    )
}

/// The rules of [`finish_confirm`], in its transaction: `None` when they hold,
/// else the reason class for the audit log and the result the page shows.
fn decide_confirm(
    tx: &wemailit_sql::Conn,
    starter: &Starter,
    same_browser: bool,
    flow: &Flow,
    claims: &serde_json::Map<String, Value>,
    ip: &str,
    now: i64,
) -> anyhow::Result<Option<(&'static str, &'static str)>> {
    let session = if same_browser {
        store::live_session_passive(tx, &starter.session, now)?
    } else {
        None
    };
    let method = store::session_method_sso(&flow.provider_id);
    let Some(session) = session.filter(|s| {
        s.user.id == starter.user_id
            && s.kind == SessionKind::Standard
            && s.method == method
            && !s.user.disabled
    }) else {
        return Ok(Some(("session_changed", "failed")));
    };
    let settings = store::sign_in(tx)?;
    let prov = store::providers(tx)?
        .into_iter()
        .find(|x| x.public_id == flow.provider_id);
    let Some(prov) = prov.filter(|x| {
        settings.as_ref().is_some_and(|s| s.sso_enabled)
            && x.issuer == flow.issuer
            && x.client_id == flow.client_id
    }) else {
        return Ok(Some(("settings_changed", "failed")));
    };
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = SsoIdentity {
        provider_id: &prov.public_id,
        issuer: &prov.issuer,
        client_id: &prov.client_id,
        subject,
    };
    if store::sso_identity_user(tx, &id)?.is_none_or(|u| u.id != session.user.id) {
        return Ok(Some(("other_person", "other_person")));
    }
    // The groups say what they would say at a sign-in: whoever is in none of
    // them loses the sessions through this provider, and whoever left the
    // administrators group the role it gave. The role is never given here.
    let through_group = session.user.sso_admin_provider.as_deref() == Some(&prov.public_id);
    let administrator = prov
        .admin_group
        .as_deref()
        .is_some_and(|g| in_group(claims, g));
    let refusal = group_refusal(&prov, claims);
    if refusal.is_some() {
        store::delete_user_method_sessions(tx, session.user.id, &method)?;
    }
    if through_group && !administrator {
        apply_admin_group(tx, session.user, &prov, claims, ip, now)?;
        return Ok(Some((
            refusal.unwrap_or("administrator_taken"),
            "no_access",
        )));
    }
    if let Some(reason) = refusal {
        return Ok(Some((reason, "no_access")));
    }
    Ok(match signed_in_at_provider(claims, now) {
        Some(at) if at >= flow.started_at() - ROUNDING_SECONDS => None,
        Some(_) => Some(("not_new", "not_new")),
        None => Some(("auth_time_missing", "not_new")),
    })
}

/// The browser goes to `/` with the session (or pending sign-in) cookie.
fn signed_in(state: &AppState, opened: Opened) -> Response {
    let now = state.clock().now();
    let mut cookies = match opened {
        Opened::Session { token, body } => vec![
            set_cookie(session_cookie(state), &token, body.session.expires_at - now),
            clear_cookie(pending_cookie(state)),
        ],
        // A session the browser already has is kept until the second step is
        // done; it ends only when the new session opens.
        Opened::Pending { token, body, .. } => vec![set_cookie(
            pending_cookie(state),
            &token,
            body.expires_at - now,
        )],
    };
    cookies.push(clear_cookie(oidc_cookie(state)));
    see_other(SIGNED_IN_PATH, cookies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_somebody_signed_in_at_the_provider() {
        let at = |iat: Value, auth_time: Value| {
            let c = serde_json::json!({ "iat": iat, "auth_time": auth_time });
            signed_in_at_provider(c.as_object().unwrap(), 5_000)
        };
        // By its age when the token was made, whatever the provider's clock.
        assert_eq!(at(9_000.into(), 8_990.into()), Some(4_990));
        assert_eq!(at(9_000.into(), 9_010.into()), Some(5_000));
        assert_eq!(at(9_000.into(), 9_999.into()), None);
        assert_eq!(at(9_000.into(), Value::Null), None);
        assert_eq!(at(9_000.into(), "8990".into()), None);
        assert_eq!(at(9_000.into(), i64::MIN.into()), None);
    }

    #[test]
    fn answers() {
        let a = parse_answer(Some("code=abc&state=xyz&session_state=1"));
        assert_eq!(a.code.as_deref().map(String::as_str), Some("abc"));
        assert!(!a.duplicate && !a.error);
        assert!(parse_answer(Some("code=a&code=b&state=x")).duplicate);
        assert!(parse_answer(Some("error=access_denied&error_description=x")).error);
        assert!(parse_answer(None).code.is_none());
    }
}
