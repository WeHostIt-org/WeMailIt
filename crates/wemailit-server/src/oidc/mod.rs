//! Single sign-on with `OpenID` Connect (authorization code flow with PKCE).
//!
//! The routes are in [`crate::api::oidc`]; this module holds what they need:
//!
//! - [`Flows`]: the short-lived, single-use, server-side record of each sign-in
//!   started in a browser (state, nonce, PKCE verifier), keyed by the hash of a
//!   random token in the `__Host-wemailit_oidc` cookie. A record is **removed**
//!   when the browser returns, before anything else is done with the answer, so
//!   it works once even when two returns race.
//! - [`Oidc::discovery`] and [`Oidc::keys`]: the discovery document and signing
//!   keys of each provider, fetched with the vetted client in [`http`] and kept
//!   for [`CACHE_SECONDS`]. An ID token signed with an unknown `kid` refreshes the
//!   keys at most once per [`KEY_REFRESH_SECONDS`] per provider.
//! - [`Oidc::exchange`]: the token request. Only the ID token is kept; access and
//!   refresh tokens are dropped at once and never stored.
//!
//! Nothing here logs or returns tokens, codes or the client secret.

pub mod http;
pub mod jwt;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use self::http::{Client, FetchError, FormPost, Trust};
use self::jwt::Jwk;
use crate::crypto::{b64url, random_bytes, sha256};

/// How long a started sign-in may take, in seconds.
pub const FLOW_SECONDS: i64 = 600;
/// Most sign-ins in progress server-wide; beyond this new ones are refused.
pub const MAX_FLOWS: usize = 10_000;
/// Most sign-ins in progress per client address (IPv4 address or IPv6 /64);
/// starting one more ends that address's oldest.
pub const MAX_FLOWS_PER_CLIENT: usize = 20;
/// How long a failed discovery is remembered per provider, in seconds: during
/// this time sign-ins with that provider fail at once instead of waiting for it
/// again.
pub const DISCOVERY_FAILURE_SECONDS: i64 = 10;
/// How long discovery documents and key sets are kept, in seconds.
pub const CACHE_SECONDS: i64 = 3600;
/// Least time between two key refreshes of one provider, in seconds.
pub const KEY_REFRESH_SECONDS: i64 = 60;

/// Settings of single sign-on that are not stored in the database.
#[derive(Debug, Clone)]
pub struct OidcOptions {
    /// Most people single sign-on creates (`WEMAILIT_SSO_MAX_PEOPLE`).
    pub max_people: u32,
}

impl Default for OidcOptions {
    fn default() -> Self {
        Self { max_people: 1000 }
    }
}

/// One sign-in in progress.
#[derive(Clone)]
pub struct Flow {
    /// Provider public id.
    pub provider_id: String,
    /// Issuer when the sign-in started.
    pub issuer: String,
    /// Client id when the sign-in started.
    pub client_id: String,
    /// `state` sent to the provider.
    pub state: Zeroizing<String>,
    /// `nonce` sent to the provider.
    pub nonce: Zeroizing<String>,
    /// PKCE code verifier.
    pub verifier: Zeroizing<String>,
    /// When it ends (Unix seconds).
    pub expires_at: i64,
    /// The client address that started it ([`crate::net::throttle_key`]), for
    /// [`MAX_FLOWS_PER_CLIENT`].
    pub client: String,
    /// What the callback does with the answer.
    pub purpose: Purpose,
}

/// What a flow is for.
#[derive(Clone, PartialEq, Eq)]
pub enum Purpose {
    /// Signing in.
    SignIn,
    /// A signed-in person links their own account (Settings → Sign-In
    /// Methods): never opens a session.
    Link(Starter),
    /// A signed-in person confirms it is them by signing in again: never opens
    /// a session.
    Confirm(Starter),
}

/// Who started a [`Purpose::Link`] or [`Purpose::Confirm`] flow: the person and
/// the hash of their session's token. The callback acts only when the browser
/// comes back with that same session, still live.
#[derive(Clone, PartialEq, Eq)]
pub struct Starter {
    /// The person (server user id).
    pub user_id: i64,
    /// SHA-256 of the session token that started it.
    pub session: [u8; 32],
}

impl std::fmt::Debug for Flow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Flow")
            .field("provider_id", &self.provider_id)
            .field("expires_at", &self.expires_at)
            .field("sign_in", &(self.purpose == Purpose::SignIn))
            .finish_non_exhaustive()
    }
}

impl Flow {
    /// A new flow with fresh random state, nonce and verifier.
    ///
    /// # Errors
    ///
    /// Random number generator failure.
    pub fn new(
        provider_id: &str,
        issuer: &str,
        client_id: &str,
        client: &str,
        now: i64,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            provider_id: provider_id.to_owned(),
            issuer: issuer.to_owned(),
            client_id: client_id.to_owned(),
            state: Zeroizing::new(b64url(&random_bytes::<32>()?)),
            nonce: Zeroizing::new(b64url(&random_bytes::<32>()?)),
            verifier: Zeroizing::new(b64url(&random_bytes::<32>()?)),
            expires_at: now + FLOW_SECONDS,
            client: client.to_owned(),
            purpose: Purpose::SignIn,
        })
    }

    /// This flow for `purpose`.
    #[must_use]
    pub fn for_purpose(mut self, purpose: Purpose) -> Self {
        self.purpose = purpose;
        self
    }

    /// When it started (Unix seconds).
    pub fn started_at(&self) -> i64 {
        self.expires_at - FLOW_SECONDS
    }

    /// The PKCE `S256` challenge of the verifier.
    pub fn challenge(&self) -> String {
        b64url(&sha256(self.verifier.as_bytes()))
    }
}

/// Sign-ins in progress, by cookie token hash.
#[derive(Default)]
pub struct Flows {
    map: Mutex<HashMap<[u8; 32], Flow>>,
}

impl std::fmt::Debug for Flows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Flows")
    }
}

impl Flows {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<[u8; 32], Flow>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps `flow` under `hash`. A client address with
    /// [`MAX_FLOWS_PER_CLIENT`] in progress loses its oldest, so one address
    /// cannot fill the table. `false` when [`MAX_FLOWS`] are in progress.
    pub fn put(&self, hash: [u8; 32], flow: Flow, now: i64) -> bool {
        let mut map = self.lock();
        map.retain(|_, f| f.expires_at > now);
        let mut own: Vec<([u8; 32], i64)> = map
            .iter()
            .filter(|(_, f)| f.client == flow.client)
            .map(|(h, f)| (*h, f.expires_at))
            .collect();
        if own.len() >= MAX_FLOWS_PER_CLIENT {
            own.sort_by_key(|(_, expires)| *expires);
            for (h, _) in own.iter().take(own.len() + 1 - MAX_FLOWS_PER_CLIENT) {
                map.remove(h);
            }
        }
        if map.len() >= MAX_FLOWS {
            return false;
        }
        map.insert(hash, flow);
        true
    }

    /// Removes and returns the flow of `hash` if it has not expired. Removed in
    /// any case: a record is used at most once.
    pub fn take(&self, hash: &[u8; 32], now: i64) -> Option<Flow> {
        self.lock().remove(hash).filter(|f| f.expires_at > now)
    }

    /// Ends every flow of a provider (its settings changed).
    pub fn forget_provider(&self, provider_id: &str) {
        self.lock().retain(|_, f| f.provider_id != provider_id);
    }

    /// How many are in progress (tests and diagnostics).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether none is in progress.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a provider's discovery document says, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// `issuer`, as the provider writes it; ID tokens must carry exactly this.
    pub issuer: String,
    /// Where the browser is sent (`https`).
    pub authorization_endpoint: Url,
    /// Token endpoint (`https`, vetted when called).
    pub token_endpoint: Url,
    /// Key set (`https`, vetted when called).
    pub jwks_uri: Url,
    /// Use HTTP Basic for the client secret (else a form field).
    pub secret_basic: bool,
}

/// Why a provider could not be used (server log and audit reason only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// The request failed.
    Fetch(FetchError),
    /// The document is not what `OpenID` Connect requires, or names an issuer
    /// other than the configured one, or a non-`https` endpoint.
    Invalid(&'static str),
}

/// The discovery document names another issuer than the setting.
const ISSUER_DIFFERS: &str = "issuer differs from the setting";
/// No `S256` code challenges.
const NO_PKCE: &str = "PKCE S256 not supported";
/// No `code` response type.
const NO_CODE_FLOW: &str = "authorization code flow not supported";
/// Neither `client_secret_basic` nor `client_secret_post`.
const NO_SECRET_AUTH: &str = "no client secret authentication supported";

/// Why Test Connection found a provider unusable. Fixed classes: nothing the
/// provider said is passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckProblem {
    /// The connect policy refused the issuer's address; nothing was sent.
    AddressNotAllowed,
    /// No name, connection or valid certificate, or every client slot was busy.
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// No discovery document there (any status but `200`).
    NotFound,
    /// The answer is not a usable discovery document.
    NotAProvider,
    /// The document names another issuer (often only the last `/` differs).
    IssuerDiffers,
    /// No authorization code flow, `S256` PKCE or client secret sign-in.
    NotSupported,
    /// The signing keys could not be fetched.
    KeysUnavailable,
    /// The key set holds no key that can check an ID token.
    NoSigningKeys,
}

impl CheckProblem {
    /// The class of a failed discovery.
    fn of_discovery(e: &ProviderError) -> Self {
        match e {
            ProviderError::Fetch(FetchError::AddressRefused(_) | FetchError::BadUrl) => {
                Self::AddressNotAllowed
            }
            ProviderError::Fetch(FetchError::Timeout) => Self::TimedOut,
            ProviderError::Fetch(FetchError::Status(_)) => Self::NotFound,
            ProviderError::Fetch(FetchError::Network(_) | FetchError::Busy) => Self::Unreachable,
            ProviderError::Invalid(why) if *why == ISSUER_DIFFERS => Self::IssuerDiffers,
            ProviderError::Invalid(why)
                if [NO_PKCE, NO_CODE_FLOW, NO_SECRET_AUTH].contains(why) =>
            {
                Self::NotSupported
            }
            ProviderError::Fetch(FetchError::TooLarge) | ProviderError::Invalid(_) => {
                Self::NotAProvider
            }
        }
    }
}

impl ProviderError {
    /// Reason class for the audit log.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Fetch(FetchError::AddressRefused(_) | FetchError::BadUrl) => {
                "provider_address_refused"
            }
            Self::Fetch(_) => "provider_unreachable",
            Self::Invalid(_) => "provider_invalid",
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fetch(e) => e.fmt(f),
            Self::Invalid(why) => f.write_str(why),
        }
    }
}

impl From<FetchError> for ProviderError {
    fn from(e: FetchError) -> Self {
        Self::Fetch(e)
    }
}

/// The configured issuer and the discovery document's `issuer` must be the same.
/// The only difference allowed is the `/` that URL normalisation adds after a bare
/// origin (`https://sso.example.com` is stored as `https://sso.example.com/`).
pub fn issuer_matches(configured: &str, discovered: &str) -> bool {
    configured == discovered
        || (configured.strip_suffix('/') == Some(discovered)
            && Url::parse(configured).is_ok_and(|u| u.path() == "/"))
}

fn https_endpoint(doc: &Value, name: &'static str) -> Result<Url, ProviderError> {
    let s = doc
        .get(name)
        .and_then(Value::as_str)
        .ok_or(ProviderError::Invalid(name))?;
    let url = Url::parse(s).map_err(|_| ProviderError::Invalid(name))?;
    http::host_port(&url).map_err(|_| ProviderError::Invalid(name))?;
    if url.fragment().is_some() {
        return Err(ProviderError::Invalid(name));
    }
    Ok(url)
}

/// Checks a discovery document for `configured_issuer`.
///
/// # Errors
///
/// [`ProviderError::Invalid`] naming the first problem.
pub fn parse_discovery(doc: &Value, configured_issuer: &str) -> Result<Discovery, ProviderError> {
    let issuer = doc
        .get("issuer")
        .and_then(Value::as_str)
        .ok_or(ProviderError::Invalid("issuer missing"))?;
    if !issuer_matches(configured_issuer, issuer) {
        return Err(ProviderError::Invalid(ISSUER_DIFFERS));
    }
    let list = |name: &str| -> Option<Vec<&str>> {
        doc.get(name)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
    };
    if let Some(methods) = list("code_challenge_methods_supported") {
        if !methods.contains(&"S256") {
            return Err(ProviderError::Invalid(NO_PKCE));
        }
    }
    if let Some(types) = list("response_types_supported") {
        if !types.contains(&"code") {
            return Err(ProviderError::Invalid(NO_CODE_FLOW));
        }
    }
    let secret_basic = match list("token_endpoint_auth_methods_supported") {
        None => true,
        Some(m) if m.contains(&"client_secret_basic") => true,
        Some(m) if m.contains(&"client_secret_post") => false,
        Some(_) => return Err(ProviderError::Invalid(NO_SECRET_AUTH)),
    };
    Ok(Discovery {
        issuer: issuer.to_owned(),
        authorization_endpoint: https_endpoint(doc, "authorization_endpoint")?,
        token_endpoint: https_endpoint(doc, "token_endpoint")?,
        jwks_uri: https_endpoint(doc, "jwks_uri")?,
        secret_basic,
    })
}

/// The discovery document's address for an issuer.
///
/// # Errors
///
/// [`FetchError::BadUrl`] for an issuer that is not an `https` URL.
pub fn discovery_url(issuer: &str) -> Result<Url, FetchError> {
    Url::parse(&format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    ))
    .map_err(|_| FetchError::BadUrl)
}

/// A provider as the single sign-on client needs it.
#[derive(Debug, Clone)]
pub struct ProviderRef<'a> {
    /// Public id (cache key).
    pub id: &'a str,
    /// Configured issuer.
    pub issuer: &'a str,
    /// Issuer host on a private network.
    pub private_network: bool,
}

impl ProviderRef<'_> {
    fn trust(&self) -> Result<Trust, ProviderError> {
        Ok(Trust::for_issuer(self.issuer, self.private_network)?)
    }
}

struct Cached<T> {
    issuer: String,
    fetched_at: i64,
    value: T,
}

/// Single sign-on state shared by the routes.
pub struct Oidc {
    client: Client,
    flows: Flows,
    discovery: Mutex<HashMap<String, Cached<Discovery>>>,
    /// Recent discovery failures, per provider ([`DISCOVERY_FAILURE_SECONDS`]).
    discovery_failed: Mutex<HashMap<String, Cached<ProviderError>>>,
    /// One discovery request per provider at a time: the others wait for its
    /// outcome (without holding a client slot) instead of asking again.
    discovery_gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    keys: Mutex<HashMap<String, Cached<Arc<Vec<Jwk>>>>>,
    options: OidcOptions,
}

impl std::fmt::Debug for Oidc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Oidc")
    }
}

fn parse_json(body: &[u8]) -> Result<Value, ProviderError> {
    serde_json::from_slice(body).map_err(|_| ProviderError::Invalid("not JSON"))
}

impl Oidc {
    /// New state. `tls_override` is `None` in every release build.
    pub fn new(options: OidcOptions, tls_override: Option<Arc<rustls::ClientConfig>>) -> Self {
        Self {
            client: Client::new(tls_override),
            flows: Flows::default(),
            discovery: Mutex::new(HashMap::new()),
            discovery_failed: Mutex::new(HashMap::new()),
            discovery_gates: Mutex::new(HashMap::new()),
            keys: Mutex::new(HashMap::new()),
            options,
        }
    }

    /// Sign-ins in progress.
    pub fn flows(&self) -> &Flows {
        &self.flows
    }

    /// Options.
    pub fn options(&self) -> &OidcOptions {
        &self.options
    }

    /// Forgets everything cached for a provider and ends its sign-ins in
    /// progress (its settings changed or it was removed).
    pub fn forget_provider(&self, provider_id: &str) {
        self.flows.forget_provider(provider_id);
        lock(&self.discovery).remove(provider_id);
        lock(&self.discovery_failed).remove(provider_id);
        lock(&self.discovery_gates).remove(provider_id);
        lock(&self.keys).remove(provider_id);
    }

    /// The cached discovery document, or the cached failure, if still valid.
    fn cached_discovery(
        &self,
        p: &ProviderRef<'_>,
        now: i64,
    ) -> Option<Result<Discovery, ProviderError>> {
        if let Some(c) = lock(&self.discovery).get(p.id) {
            if c.issuer == p.issuer && now - c.fetched_at < CACHE_SECONDS && now >= c.fetched_at {
                return Some(Ok(c.value.clone()));
            }
        }
        if let Some(c) = lock(&self.discovery_failed).get(p.id) {
            if c.issuer == p.issuer
                && now - c.fetched_at < DISCOVERY_FAILURE_SECONDS
                && now >= c.fetched_at
            {
                return Some(Err(c.value.clone()));
            }
        }
        None
    }

    /// The provider's discovery document (cached for [`CACHE_SECONDS`]). A
    /// failure is remembered for [`DISCOVERY_FAILURE_SECONDS`], and only one
    /// request per provider fetches it at a time, so a provider that is down
    /// holds at most one of the client's slots.
    ///
    /// # Errors
    ///
    /// See [`ProviderError`].
    pub async fn discovery(
        &self,
        p: &ProviderRef<'_>,
        now: i64,
    ) -> Result<Discovery, ProviderError> {
        if let Some(found) = self.cached_discovery(p, now) {
            return found;
        }
        let gate = lock(&self.discovery_gates)
            .entry(p.id.to_owned())
            .or_default()
            .clone();
        let _one_at_a_time = gate.lock().await;
        // Another request may have fetched it (or failed) while this one waited.
        if let Some(found) = self.cached_discovery(p, now) {
            return found;
        }
        let fetched = self.fetch_discovery(p).await;
        match &fetched {
            Ok(d) => {
                lock(&self.discovery_failed).remove(p.id);
                lock(&self.discovery).insert(
                    p.id.to_owned(),
                    Cached {
                        issuer: p.issuer.to_owned(),
                        fetched_at: now,
                        value: d.clone(),
                    },
                );
            }
            Err(e) => {
                lock(&self.discovery_failed).insert(
                    p.id.to_owned(),
                    Cached {
                        issuer: p.issuer.to_owned(),
                        fetched_at: now,
                        value: e.clone(),
                    },
                );
            }
        }
        fetched
    }

    async fn fetch_discovery(&self, p: &ProviderRef<'_>) -> Result<Discovery, ProviderError> {
        let trust = p.trust()?;
        let body = self.client.get(&trust, &discovery_url(p.issuer)?).await?;
        parse_discovery(&parse_json(&body)?, p.issuer)
    }

    /// Test Connection: fetches the discovery document and the signing keys now,
    /// with the same rules as a sign-in, past the caches and without filling them.
    /// The client id and secret are not used.
    ///
    /// # Errors
    ///
    /// The first [`CheckProblem`] found.
    pub async fn check(&self, issuer: &str, private_network: bool) -> Result<(), CheckProblem> {
        let p = ProviderRef {
            id: "",
            issuer,
            private_network,
        };
        let d = self
            .fetch_discovery(&p)
            .await
            .map_err(|e| CheckProblem::of_discovery(&e))?;
        let trust = p.trust().map_err(|_| CheckProblem::AddressNotAllowed)?;
        let body = self
            .client
            .get(&trust, &d.jwks_uri)
            .await
            .map_err(|_| CheckProblem::KeysUnavailable)?;
        let doc = parse_json(&body).map_err(|_| CheckProblem::KeysUnavailable)?;
        match jwt::parse_jwks(&doc) {
            Some(keys) if !keys.is_empty() => Ok(()),
            _ => Err(CheckProblem::NoSigningKeys),
        }
    }

    /// The provider's signing keys (cached). With `refresh_for` (a `kid` not in
    /// the cached set) they are fetched again, at most once per
    /// [`KEY_REFRESH_SECONDS`].
    ///
    /// # Errors
    ///
    /// See [`ProviderError`].
    pub async fn keys(
        &self,
        p: &ProviderRef<'_>,
        d: &Discovery,
        refresh_for: Option<&str>,
        now: i64,
    ) -> Result<Arc<Vec<Jwk>>, ProviderError> {
        if let Some(c) = lock(&self.keys).get(p.id) {
            let fresh =
                c.issuer == p.issuer && now - c.fetched_at < CACHE_SECONDS && now >= c.fetched_at;
            let knows =
                refresh_for.is_none_or(|kid| c.value.iter().any(|k| k.kid.as_deref() == Some(kid)));
            let recently = now - c.fetched_at < KEY_REFRESH_SECONDS && now >= c.fetched_at;
            if fresh && (knows || recently) {
                return Ok(c.value.clone());
            }
        }
        let trust = p.trust()?;
        let body = self.client.get(&trust, &d.jwks_uri).await?;
        let keys =
            jwt::parse_jwks(&parse_json(&body)?).ok_or(ProviderError::Invalid("not a key set"))?;
        let keys = Arc::new(keys);
        lock(&self.keys).insert(
            p.id.to_owned(),
            Cached {
                issuer: p.issuer.to_owned(),
                fetched_at: now,
                value: keys.clone(),
            },
        );
        Ok(keys)
    }

    /// Exchanges the authorization code for tokens and returns the ID token only.
    ///
    /// # Errors
    ///
    /// See [`ProviderError`]; a refused code is [`FetchError::Status`].
    pub async fn exchange(
        &self,
        p: &ProviderRef<'_>,
        d: &Discovery,
        exchange: &Exchange<'_>,
    ) -> Result<Zeroizing<String>, ProviderError> {
        let enc =
            |s: &str| -> String { url::form_urlencoded::byte_serialize(s.as_bytes()).collect() };
        // Built in a block: the serializer is not `Send` and must be gone
        // before the request is awaited.
        let (body, authorization) = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("grant_type", "authorization_code")
                .append_pair("code", exchange.code)
                .append_pair("redirect_uri", exchange.redirect_uri)
                .append_pair("code_verifier", exchange.verifier);
            let authorization = if d.secret_basic {
                let raw = Zeroizing::new(format!(
                    "{}:{}",
                    enc(exchange.client_id),
                    enc(exchange.client_secret)
                ));
                Some(Zeroizing::new(format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
                )))
            } else {
                form.append_pair("client_id", exchange.client_id)
                    .append_pair("client_secret", exchange.client_secret);
                None
            };
            (Zeroizing::new(form.finish()), authorization)
        };
        let trust = p.trust()?;
        let answer = self
            .client
            .post_form(
                &trust,
                &d.token_endpoint,
                FormPost {
                    body,
                    authorization,
                },
            )
            .await?;
        let mut json = parse_json(&answer)?;
        let id_token = json
            .get("id_token")
            .and_then(Value::as_str)
            .map(|s| Zeroizing::new(s.to_owned()))
            .ok_or(ProviderError::Invalid("no ID token in the token answer"));
        // Access and refresh tokens are never kept.
        zero_strings(&mut json);
        id_token
    }
}

/// What the token request sends.
pub struct Exchange<'a> {
    /// The code from the browser.
    pub code: &'a str,
    /// The PKCE verifier.
    pub verifier: &'a str,
    /// The redirect URI used to start.
    pub redirect_uri: &'a str,
    /// Client id.
    pub client_id: &'a str,
    /// Client secret.
    pub client_secret: &'a str,
}

fn zero_strings(v: &mut Value) {
    match v {
        Value::String(s) => zeroize::Zeroize::zeroize(s),
        Value::Array(a) => a.iter_mut().for_each(zero_strings),
        Value::Object(o) => o.values_mut().for_each(zero_strings),
        _ => {}
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn issuers() {
        assert!(issuer_matches("https://a.example/x", "https://a.example/x"));
        assert!(issuer_matches("https://a.example/", "https://a.example"));
        assert!(!issuer_matches(
            "https://a.example/x/",
            "https://a.example/x"
        ));
        assert!(!issuer_matches(
            "https://a.example/x",
            "https://b.example/x"
        ));
    }

    #[test]
    fn discovery_documents() {
        let good = json!({
            "issuer": "https://a.example/x",
            "authorization_endpoint": "https://a.example/auth",
            "token_endpoint": "https://a.example/token",
            "jwks_uri": "https://keys.example/jwks",
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
        });
        let d = parse_discovery(&good, "https://a.example/x").unwrap();
        assert!(!d.secret_basic);
        assert!(parse_discovery(&good, "https://b.example/x").is_err());
        let mut plain = good.clone();
        plain["token_endpoint"] = json!("http://a.example/token");
        assert!(parse_discovery(&plain, "https://a.example/x").is_err());
        let mut no_pkce = good.clone();
        no_pkce["code_challenge_methods_supported"] = json!(["plain"]);
        assert!(parse_discovery(&no_pkce, "https://a.example/x").is_err());
    }

    #[test]
    fn one_client_address_cannot_fill_the_flows() {
        let f = Flows::default();
        for i in 0..u8::try_from(MAX_FLOWS_PER_CLIENT + 5).unwrap() {
            let at = 100 + i64::from(i);
            let flow = Flow::new("p", "https://a", "c", "198.51.100.7", at).unwrap();
            assert!(f.put([i; 32], flow, at));
        }
        assert_eq!(f.len(), MAX_FLOWS_PER_CLIENT);
        // The oldest of that address were ended, the newest kept.
        assert!(f.take(&[0; 32], 200).is_none());
        assert!(f.take(&[4; 32], 200).is_none());
        assert!(f.take(&[5; 32], 200).is_some());
        // Another address is not affected.
        let other = Flow::new("p", "https://a", "c", "203.0.113.9", 200).unwrap();
        assert!(f.put([200; 32], other, 200));
        assert_eq!(f.len(), MAX_FLOWS_PER_CLIENT);
    }

    #[test]
    fn flows_are_single_use_and_expire() {
        let f = Flows::default();
        let flow = Flow::new("p", "https://a", "c", "198.51.100.7", 100).unwrap();
        assert_eq!(flow.challenge().len(), 43);
        assert!(f.put([1; 32], flow.clone(), 100));
        assert!(f.take(&[1; 32], 101).is_some());
        assert!(f.take(&[1; 32], 101).is_none());
        assert!(f.put([2; 32], flow, 100));
        assert!(f.take(&[2; 32], 100 + FLOW_SECONDS).is_none());
    }
}
