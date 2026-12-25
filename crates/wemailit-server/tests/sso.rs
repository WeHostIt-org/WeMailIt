//! Single sign-on (`OpenID` Connect, authorization code flow) against a local fake
//! identity provider: an HTTPS server on 127.0.0.1 with a test certificate that
//! only the test hooks trust, and a provider set to `privateNetwork: true` (the
//! production allowance for an issuer on a private network). Everything else is
//! production behaviour: the address checks, TLS, discovery, the token request
//! with PKCE, ID token validation and the sign-in rules.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::{Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, CLIENT_SECRET};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use ring::rand::SystemRandom;
use ring::signature::{self, EcdsaKeyPair, KeyPair, RsaKeyPair};
use serde_json::{json, Value};
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;

const SLUG: &str = "example-sso";
const CLIENT_ID: &str = "wemailit";
const PUBLIC_URL: &str = "https://webmail.example.com";
const SESSION: &str = "__Host-wemailit_session";
const PENDING: &str = "__Host-wemailit_pending";
const FLOW: &str = "__Host-wemailit_oidc";
/// The test clock (`common::Builder::build`).
const NOW: i64 = 1_800_000_000;
const RSA_KEY: &[u8] = include_bytes!("fixtures/sso_test_rsa_key.pk8");

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// How the fake signs the next ID token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Signer {
    Es256,
    Rs256,
    /// ES256 with a key that is not in the published key set, under its `kid`.
    WrongKey,
    /// `alg: none`, no signature.
    None,
    /// HS256 keyed with the client secret.
    Hs256,
}

/// What the next ID token says.
#[derive(Clone, Debug)]
struct Spec {
    sub: String,
    email: Option<String>,
    email_verified: bool,
    iss: Option<String>,
    aud: Value,
    exp_offset: i64,
    /// When the token is issued (the test clock moves).
    at: i64,
    /// Sent as `email_verified` instead of the boolean (for example a string).
    verified_claim: Option<Value>,
    nonce: Option<String>,
    signer: Signer,
    /// More claims (for example `preferred_username`); `null` removes one.
    extra: Value,
}

impl Spec {
    fn person(sub: &str, email: &str) -> Self {
        Self {
            sub: sub.to_owned(),
            email: Some(email.to_owned()),
            email_verified: true,
            iss: None,
            aud: json!(CLIENT_ID),
            exp_offset: 300,
            at: NOW,
            verified_claim: None,
            nonce: None,
            signer: Signer::Es256,
            extra: json!({}),
        }
    }
}

/// Runs once when the provider answers the next token request (while the server
/// is between its first look at the settings and its transaction).
type TokenHook = Box<dyn FnOnce() + Send>;

struct Grant {
    nonce: String,
    challenge: String,
    redirect_uri: String,
}

#[derive(Default)]
struct IdpState {
    discovery_patch: Option<Value>,
    grants: HashMap<String, Grant>,
    next: Option<Spec>,
    /// Specs for particular codes (callbacks run in parallel); else `next`.
    by_code: HashMap<String, Spec>,
    token_requests: usize,
    issued: Vec<String>,
    paths: Vec<String>,
    on_token: Option<TokenHook>,
}

/// The fake identity provider.
struct FakeIdp {
    port: u16,
    cert: Vec<u8>,
    state: Arc<Mutex<IdpState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeIdp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Keys {
    ec: Arc<EcdsaKeyPair>,
    other_ec: EcdsaKeyPair,
    rsa: RsaKeyPair,
}

fn ec_key() -> EcdsaKeyPair {
    let rng = SystemRandom::new();
    let alg = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap()
}

impl FakeIdp {
    fn issuer(&self) -> String {
        format!("https://127.0.0.1:{}/idp", self.port)
    }

    async fn start() -> Self {
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = certified.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()),
        );
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(IdpState::default()));
        let ec = Arc::new(ec_key());
        let keys = Arc::new(Keys {
            ec: ec.clone(),
            other_ec: ec_key(),
            rsa: RsaKeyPair::from_pkcs8(RSA_KEY).unwrap(),
        });
        let issuer = format!("https://127.0.0.1:{port}/idp");
        let st = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let (st, keys, issuer) = (st.clone(), keys.clone(), issuer.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let service = hyper::service::service_fn(move |req| {
                        let (st, keys, issuer) = (st.clone(), keys.clone(), issuer.clone());
                        async move {
                            Ok::<_, std::convert::Infallible>(
                                handle(req, &st, &keys, &issuer).await,
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                        .await;
                });
            }
        });
        Self {
            port,
            cert: cert.to_vec(),
            state,
            task,
        }
    }

    fn set_next(&self, spec: Spec) {
        self.state.lock().unwrap().next = Some(spec);
    }

    fn set_for(&self, code: &str, spec: Spec) {
        self.state
            .lock()
            .unwrap()
            .by_code
            .insert(code.to_owned(), spec);
    }

    fn on_token(&self, hook: TokenHook) {
        self.state.lock().unwrap().on_token = Some(hook);
    }

    fn patch_discovery(&self, patch: Value) {
        self.state.lock().unwrap().discovery_patch = Some(patch);
    }

    fn token_requests(&self) -> usize {
        self.state.lock().unwrap().token_requests
    }

    fn paths(&self) -> Vec<String> {
        self.state.lock().unwrap().paths.clone()
    }

    fn issued(&self) -> Vec<String> {
        self.state.lock().unwrap().issued.clone()
    }

    /// The provider's side of the browser visit: checks the authorization request
    /// and returns a code for it.
    fn authorize(&self, location: &str) -> String {
        let url = url::Url::parse(location).unwrap();
        assert_eq!(url.path(), "/idp/authorize");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], CLIENT_ID);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["scope"], "openid email profile");
        assert_eq!(
            q["redirect_uri"],
            format!("{PUBLIC_URL}/auth/oidc/{SLUG}/callback")
        );
        assert!(q["state"].len() >= 32 && q["nonce"].len() >= 32);
        let mut st = self.state.lock().unwrap();
        let code = format!("code-{}", st.grants.len() + st.token_requests + 1);
        st.grants.insert(
            code.clone(),
            Grant {
                nonce: q["nonce"].clone(),
                challenge: q["code_challenge"].clone(),
                redirect_uri: q["redirect_uri"].clone(),
            },
        );
        code
    }
}

fn reply(status: u16, body: &Value) -> hyper::Response<Full<Bytes>> {
    hyper::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

async fn handle(
    req: hyper::Request<hyper::body::Incoming>,
    st: &Mutex<IdpState>,
    keys: &Keys,
    issuer: &str,
) -> hyper::Response<Full<Bytes>> {
    let path = req.uri().path().to_owned();
    st.lock().unwrap().paths.push(path.clone());
    match path.as_str() {
        "/idp/.well-known/openid-configuration" => {
            let mut doc = json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/jwks"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
                "id_token_signing_alg_values_supported": ["RS256", "ES256"],
            });
            if let Some(Value::Object(patch)) = &st.lock().unwrap().discovery_patch {
                for (k, v) in patch {
                    doc[k] = v.clone();
                }
            }
            reply(200, &doc)
        }
        "/idp/jwks" => {
            let point = keys.ec.public_key().as_ref();
            let rsa: ring::rsa::PublicKeyComponents<Vec<u8>> = keys.rsa.public().into();
            reply(
                200,
                &json!({ "keys": [
                    { "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": "ec1",
                      "x": b64(&point[1..33]), "y": b64(&point[33..65]) },
                    { "kty": "RSA", "use": "sig", "alg": "RS256", "kid": "rsa1",
                      "n": b64(&rsa.n),
                      "e": b64(&rsa.e) },
                ]}),
            )
        }
        // What Authentik publishes for a provider without a signing key.
        "/idp/no-keys" => reply(200, &json!({})),
        "/idp/token" => {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let body = req.into_body().collect().await.unwrap().to_bytes();
            let form: HashMap<String, String> =
                url::form_urlencoded::parse(&body).into_owned().collect();
            let mut st = st.lock().unwrap();
            st.token_requests += 1;
            if let Some(hook) = st.on_token.take() {
                hook();
            }
            let expected_auth = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
            );
            let for_code = form.get("code").and_then(|c| st.by_code.remove(c));
            let grant = form.get("code").and_then(|c| st.grants.remove(c));
            let verifier_ok = |g: &Grant| {
                form.get("code_verifier").is_some_and(|v| {
                    b64(ring::digest::digest(&ring::digest::SHA256, v.as_bytes()).as_ref())
                        == g.challenge
                })
            };
            let Some(grant) = grant.filter(|g| {
                form.get("grant_type").map(String::as_str) == Some("authorization_code")
                    && form.get("redirect_uri") == Some(&g.redirect_uri)
                    && verifier_ok(g)
                    && auth.as_deref() == Some(expected_auth.as_str())
            }) else {
                return reply(400, &json!({ "error": "invalid_grant" }));
            };
            let spec = for_code.or_else(|| st.next.clone()).expect("a token spec");
            let token = mint(&spec, &grant.nonce, keys, issuer);
            st.issued.push(token.clone());
            reply(
                200,
                &json!({ "access_token": "access-token-not-kept", "token_type": "Bearer",
                         "refresh_token": "refresh-token-not-kept", "id_token": token }),
            )
        }
        _ => reply(404, &json!({})),
    }
}

fn mint(spec: &Spec, nonce: &str, keys: &Keys, issuer: &str) -> String {
    let (alg, kid) = match spec.signer {
        Signer::Es256 | Signer::WrongKey => ("ES256", "ec1"),
        Signer::Rs256 => ("RS256", "rsa1"),
        Signer::None => ("none", "ec1"),
        Signer::Hs256 => ("HS256", "ec1"),
    };
    let header = json!({ "alg": alg, "kid": kid, "typ": "JWT" });
    let mut claims = json!({
        "iss": spec.iss.clone().unwrap_or_else(|| issuer.to_owned()),
        "sub": spec.sub,
        "aud": spec.aud,
        "iat": spec.at,
        "exp": spec.at + spec.exp_offset,
        "nonce": spec.nonce.clone().unwrap_or_else(|| nonce.to_owned()),
        "name": "Sam Rivera",
        "email_verified": spec.verified_claim.clone().unwrap_or(json!(spec.email_verified)),
    });
    if let Some(e) = &spec.email {
        claims["email"] = json!(e);
    }
    if let Value::Object(extra) = &spec.extra {
        for (k, v) in extra {
            if v.is_null() {
                claims.as_object_mut().unwrap().remove(k);
            } else {
                claims[k] = v.clone();
            }
        }
    }
    let input = format!(
        "{}.{}",
        b64(header.to_string().as_bytes()),
        b64(claims.to_string().as_bytes())
    );
    let rng = SystemRandom::new();
    let sig = match spec.signer {
        Signer::Es256 => keys
            .ec
            .sign(&rng, input.as_bytes())
            .unwrap()
            .as_ref()
            .to_vec(),
        Signer::WrongKey => keys
            .other_ec
            .sign(&rng, input.as_bytes())
            .unwrap()
            .as_ref()
            .to_vec(),
        Signer::Rs256 => {
            let mut sig = vec![0; keys.rsa.public().modulus_len()];
            keys.rsa
                .sign(
                    &signature::RSA_PKCS1_SHA256,
                    &rng,
                    input.as_bytes(),
                    &mut sig,
                )
                .unwrap();
            sig
        }
        Signer::None => Vec::new(),
        Signer::Hs256 => {
            let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, CLIENT_SECRET.as_bytes());
            ring::hmac::sign(&k, input.as_bytes()).as_ref().to_vec()
        }
    };
    format!("{input}.{}", b64(&sig))
}

/// A setup body with one provider at the fake.
fn setup_body(idp: &FakeIdp) -> Value {
    let mut body = common::default_setup();
    body["signInMethods"]["singleSignOn"]["providers"] = json!([{
        "type": "authentik",
        "buttonName": "Example SSO",
        "issuer": idp.issuer(),
        "clientId": CLIENT_ID,
        "clientSecret": CLIENT_SECRET,
        "privateNetwork": true
    }]);
    body
}

/// A set-up server whose provider is the fake, and the administrator's client.
async fn server(idp: &FakeIdp) -> TestServer {
    server_with(idp, setup_body(idp)).await
}

async fn server_with(idp: &FakeIdp, body: Value) -> TestServer {
    let s = TestServer::builder()
        .public_origin(PUBLIC_URL)
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(std::slice::from_ref(&idp.cert)).unwrap(),
            ..MailOptions::default()
        })
        .build();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c.post("/api/v1/setup/complete", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s
}

fn location(r: &Res) -> String {
    r.headers
        .get("location")
        .map_or_else(String::new, |v| v.to_str().unwrap().to_owned())
}

/// Start, the provider's answer and the callback; returns the callback answer.
async fn sign_in(c: &mut Client<'_>, idp: &FakeIdp, spec: Spec) -> Res {
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let to = location(&r);
    assert!(
        to.starts_with(&format!("{}/authorize?", idp.issuer())),
        "{to}"
    );
    let code = idp.authorize(&to);
    let state = query(&to, "state");
    idp.set_next(spec);
    c.get(&format!(
        "/auth/oidc/{SLUG}/callback?code={code}&state={state}&session_state=x"
    ))
    .await
}

fn query(url: &str, name: &str) -> String {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap()
}

fn assert_refused(r: &Res, c: &Client<'_>) {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(r), "/?sso=failed");
    assert_eq!(r.body, "");
    assert!(!c.cookies.contains_key(SESSION));
    assert!(!c.cookies.contains_key(PENDING));
    assert!(!c.cookies.contains_key(FLOW));
}

fn assert_signed_in(r: &Res, c: &Client<'_>) {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(r), "/");
    assert!(c.cookies.contains_key(SESSION), "{:?}", r.headers);
    assert!(!c.cookies.contains_key(FLOW));
}

async fn admin(s: &TestServer) -> Client<'_> {
    let mut a = s.client();
    a.ip = SocketAddr::from(([203, 0, 113, 200], 40000));
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a
}

async fn refusals(s: &TestServer) -> Vec<String> {
    let mut a = admin(s).await;
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "auth.sso_refused")
        .map(|e| {
            e["details"]["reason"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

async fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.state
        .db()
        .call(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .await
        .unwrap()
}

/// The browser's session as the API reports it, keeping the CSRF token.
async fn session(c: &mut Client<'_>) -> Res {
    let r = c.get("/api/v1/auth/session").await;
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    r
}

#[tokio::test]
async fn a_new_person_signs_in_and_is_created_once() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = s.client();
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    // The flow cookie: host-only, secure, HTTP only, Lax, ten minutes.
    let set = r.set_cookies();
    let flow = set.iter().find(|c| c.starts_with(FLOW)).unwrap();
    assert!(flow.contains("SameSite=Lax") && flow.contains("Secure") && flow.contains("HttpOnly"));
    assert!(flow.contains("Path=/") && flow.contains("Max-Age=600") && !flow.contains("Domain"));
    assert_eq!(r.headers["cache-control"], "no-store");
    c.cookies.clear();

    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    let me = session(&mut c).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.json()["session"]["method"], "single_sign_on");
    assert_eq!(me.json()["user"]["email"], "sam@example.net");
    assert_eq!(me.json()["user"]["role"], "user");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);

    // Again in another browser: the same person, found by subject.
    let mut d = s.client();
    d.ip = SocketAddr::from(([203, 0, 113, 11], 40000));
    let r = sign_in(&mut d, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &d);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);

    // The audit log records the sign-ins.
    let mut a = admin(&s).await;
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    let entries = log["entries"].as_array().unwrap();
    let ok: Vec<&Value> = entries
        .iter()
        .filter(|e| e["details"]["method"] == "single_sign_on")
        .collect();
    assert_eq!(ok.len(), 2, "{entries:?}");
    // Discovery and keys were fetched once each (cached).
    let paths = idp.paths();
    let n = |p: &str| paths.iter().filter(|x| x.as_str() == p).count();
    assert_eq!(n("/idp/.well-known/openid-configuration"), 1);
    assert_eq!(n("/idp/jwks"), 1);
}

#[tokio::test]
async fn rs256_tokens_are_accepted() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = s.client();
    let mut spec = Spec::person("sub-rsa", "rsa@example.net");
    spec.signer = Signer::Rs256;
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
}

/// Every bad answer or token is refused with the same redirect, and no session.
#[tokio::test]
async fn bad_answers_and_tokens_are_refused() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let base = || Spec::person("sub-x", "x@example.net");
    let mut cases: Vec<(&str, Spec, &str)> = Vec::new();
    let mut spec = base();
    spec.nonce = Some("another-nonce-value-that-is-long-enough".into());
    cases.push(("wrong nonce", spec, "token_nonce"));
    let mut spec = base();
    spec.signer = Signer::WrongKey;
    cases.push(("bad signature", spec, "token_signature"));
    let mut spec = base();
    spec.signer = Signer::None;
    cases.push(("alg none", spec, "token_algorithm"));
    let mut spec = base();
    spec.signer = Signer::Hs256;
    cases.push(("HMAC", spec, "token_algorithm"));
    let mut spec = base();
    spec.iss = Some("https://evil.example/idp".into());
    cases.push(("wrong issuer", spec, "token_issuer"));
    let mut spec = base();
    spec.aud = json!("someone-else");
    cases.push(("wrong audience", spec, "token_audience"));
    let mut spec = base();
    spec.aud = json!(["someone-else", CLIENT_ID]);
    cases.push(("several audiences, no azp", spec, "token_audience"));
    let mut spec = base();
    spec.exp_offset = -120;
    cases.push(("expired", spec, "token_time"));
    let mut spec = base();
    spec.email_verified = false;
    cases.push(("unverified email", spec, "email_unverified"));
    let mut spec = base();
    spec.email = None;
    cases.push(("no email", spec, "email_missing"));

    for (i, (what, spec, reason)) in cases.into_iter().enumerate() {
        let mut c = s.client();
        c.ip = SocketAddr::from(([198, 51, 100, u8::try_from(i + 1).unwrap()], 40000));
        let r = sign_in(&mut c, &idp, spec).await;
        assert_refused(&r, &c);
        let reasons = refusals(&s).await;
        assert_eq!(
            reasons.first().map(String::as_str),
            Some(reason),
            "{what}: {reasons:?}"
        );
    }
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

#[tokio::test]
async fn a_wrong_or_reused_state_is_refused() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;

    // Wrong state: refused, and the flow is used up.
    let mut c = s.client();
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    let to = location(&r);
    let code = idp.authorize(&to);
    let flow = c.cookies[FLOW].clone();
    idp.set_next(Spec::person("sub-y", "y@example.net"));
    let r = c
        .get(&format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state=forged"
        ))
        .await;
    assert_refused(&r, &c);
    c.cookies.insert(FLOW.into(), flow);
    let state = query(&to, "state");
    let r = c
        .get(&format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state={state}"
        ))
        .await;
    assert_refused(&r, &c);
    assert_eq!(idp.token_requests(), 0);

    // No flow cookie at all (a callback opened in another browser).
    let mut other = s.client();
    let r = other
        .get(&format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state={state}"
        ))
        .await;
    assert_refused(&r, &other);

    // Reused: a completed flow cannot be replayed.
    let mut c = s.client();
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    let to = location(&r);
    let code = idp.authorize(&to);
    let flow = c.cookies[FLOW].clone();
    let state = query(&to, "state");
    idp.set_next(Spec::person("sub-y", "y@example.net"));
    let url = format!("/auth/oidc/{SLUG}/callback?code={code}&state={state}");
    let r = c.get(&url).await;
    assert_signed_in(&r, &c);
    let mut replay = s.client();
    replay.cookies.insert(FLOW.into(), flow);
    let r = replay.get(&url).await;
    assert_refused(&r, &replay);
    assert_eq!(idp.token_requests(), 1);
    // Recorded (repeats of the same refusal are coalesced into one entry).
    let reasons = refusals(&s).await;
    assert!(
        !reasons.is_empty() && reasons.iter().all(|r| r == "state_invalid"),
        "{reasons:?}"
    );
}

#[tokio::test]
async fn an_email_match_does_not_take_over_an_existing_account() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    s.add_user("bea@example.com", common::USER_PASSWORD).await;
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-bea", "Bea@Example.com")).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["account_exists"]);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    // The administrator's address: the same.
    let mut c = s.client();
    c.ip = SocketAddr::from(([203, 0, 113, 12], 40000));
    let r = sign_in(&mut c, &idp, Spec::person("sub-dana", ADMIN_EMAIL)).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    // Bea still signs in with her password.
    let mut b = s.client();
    assert_eq!(
        b.login("bea@example.com", common::USER_PASSWORD)
            .await
            .status,
        StatusCode::OK
    );
}

/// A person whose single sign-on identity is linked to an administrator.
async fn link_administrator(s: &TestServer, idp: &FakeIdp) {
    let sql = format!(
        "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         SELECT u.id, p.public_id, p.issuer, p.client_id, 'sub-dana', 1
         FROM users u, sso_providers p WHERE u.role = 'administrator' AND p.issuer LIKE '{}%'",
        idp.issuer()
    );
    s.state
        .db()
        .call(move |c| Ok(c.batch(&sql)?))
        .await
        .unwrap();
    assert_eq!(count(s, "SELECT count(*) FROM sso_identities").await, 1);
}

/// The current sign-in settings as a request body.
fn sign_in_body(current: &Value) -> Value {
    let providers: Vec<Value> = current["singleSignOn"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            json!({ "id": p["id"], "type": p["type"], "buttonName": p["buttonName"],
                    "issuer": p["issuer"], "clientId": p["clientId"],
                    "emailClaim": p["emailClaim"], "newPeople": p["newPeople"],
                    "requireVerifiedEmail": p["requireVerifiedEmail"],
                    "privateNetwork": p["privateNetwork"] })
        })
        .collect();
    json!({
        "localAccounts": current["localAccounts"],
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": true, "providers": providers,
                          "allowAdministrators": current["singleSignOn"]["allowAdministrators"] }
    })
}

#[tokio::test]
async fn administrators_are_refused_unless_allowed() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    link_administrator(&s, &idp).await;
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-dana", ADMIN_EMAIL)).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["administrator"]);

    // Allowing it needs a fresh "Confirm It Is You".
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    assert_eq!(current["singleSignOn"]["allowAdministrators"], false);
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut c = s.client();
    c.ip = SocketAddr::from(([203, 0, 113, 13], 40000));
    let r = sign_in(&mut c, &idp, Spec::person("sub-dana", ADMIN_EMAIL)).await;
    assert_signed_in(&r, &c);
    assert_eq!(
        session(&mut c).await.json()["user"]["role"],
        "administrator"
    );

    // Turning it off again ends that session.
    body["singleSignOn"]["allowAdministrators"] = json!(false);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn changing_the_issuer_ends_sessions_and_links() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);

    // Saving without changes keeps both.
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);

    // Only a trailing slash added: the same issuer, links and sessions kept.
    body["singleSignOn"]["providers"][0]["issuer"] = json!(format!("{}/", idp.issuer()));
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);

    body["singleSignOn"]["providers"][0]["issuer"] = json!(format!("{}2", idp.issuer()));
    // A new issuer needs the secret again (it is never sent to a new address).
    body["singleSignOn"]["providers"][0]["clientSecret"] = json!(CLIENT_SECRET);
    // Refused while it would strand someone, saying how many.
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    assert!(
        r.body.contains("removes 1 single sign-on identity link."),
        "{}",
        r.body
    );
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    // Acknowledged, a new issuer still needs "Confirm It Is You".
    body["singleSignOn"]["removeIdentityLinks"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    // Saved once the administrator says the links may go and confirmed it is them.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    // The person stays (no deletes beyond the links).
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    // The administrator's own password session is untouched.
    assert_eq!(session(&mut a).await.status, StatusCode::OK);

    // A flow started before a client id change cannot finish.
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"][0]["issuer"] = json!(idp.issuer());
    body["singleSignOn"]["providers"][0]["clientSecret"] = json!(CLIENT_SECRET);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = s.client();
    c.ip = SocketAddr::from(([203, 0, 113, 14], 40000));
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    let to = location(&r);
    let code = idp.authorize(&to);
    body["singleSignOn"]["providers"][0]["clientId"] = json!("other-client");
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    idp.set_next(Spec::person("sub-sam", "sam@example.net"));
    let r = c
        .get(&format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state={}",
            query(&to, "state")
        ))
        .await;
    assert_refused(&r, &c);
}

#[tokio::test]
async fn test_connection_says_what_it_found() {
    const TEST: &str = "/api/v1/setup/sso/test";
    let idp = FakeIdp::start().await;
    let s = TestServer::builder()
        .public_origin(PUBLIC_URL)
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(std::slice::from_ref(&idp.cert)).unwrap(),
            ..MailOptions::default()
        })
        .build();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let body =
        |issuer: String| json!({ "type": "authentik", "issuer": issuer, "privateNetwork": true });

    let ask = json!({ "type": "authentik", "issuer": idp.issuer() });
    let r = c.post(TEST, &ask).await;
    assert_eq!(
        r.json(),
        json!({ "outcome": "address_not_allowed", "publicUrlSet": true })
    );
    assert_eq!(idp.paths(), Vec::<String>::new(), "nothing is fetched");

    // The discovery URL works as well as the issuer.
    let discovery = format!("{}/.well-known/openid-configuration", idp.issuer());
    for issuer in [idp.issuer(), discovery] {
        let r = c.post(TEST, &body(issuer)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.json()["outcome"], "connected");
    }
    assert_eq!(idp.token_requests(), 0, "no code or secret is sent");

    // Nothing is cached: a change at the provider shows at once.
    let here = |path: &str| format!("https://127.0.0.1:{}/idp/{path}", idp.port);
    for (patch, outcome) in [
        (
            json!({ "issuer": format!("{}/", idp.issuer()) }),
            "issuer_differs",
        ),
        (
            json!({ "code_challenge_methods_supported": ["plain"] }),
            "not_supported",
        ),
        (
            json!({ "token_endpoint": "http://127.0.0.1/token" }),
            "not_a_provider",
        ),
        (json!({ "jwks_uri": here("missing") }), "keys_unavailable"),
        (
            json!({ "jwks_uri": "https://192.168.10.20/jwks" }),
            "keys_unavailable",
        ),
        (json!({ "jwks_uri": here("no-keys") }), "no_signing_keys"),
    ] {
        idp.patch_discovery(patch.clone());
        let r = c.post(TEST, &body(idp.issuer())).await;
        assert_eq!(r.json()["outcome"], outcome, "{patch}");
    }
    let r = c.post(TEST, &body(here("elsewhere"))).await;
    assert_eq!(r.json()["outcome"], "not_found");

    // Every test is in the audit log, with the host and outcome only.
    let r = c
        .post("/api/v1/setup/complete", &common::default_setup())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let rows: Vec<Value> = audit_entries(&mut c)
        .await
        .into_iter()
        .filter(|e| e["action"] == "setup.sso_tested")
        .collect();
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().any(|e| e["details"]
        == json!({ "host": "127.0.0.1", "privateNetwork": true, "outcome": "connected" })));
}

#[tokio::test]
async fn private_addresses_are_refused() {
    // The issuer on a private address without the private network allowance:
    // nothing is fetched.
    let idp = FakeIdp::start().await;
    let mut body = setup_body(&idp);
    body["signInMethods"]["singleSignOn"]["providers"][0]["privateNetwork"] = json!(false);
    let s = server_with(&idp, body).await;
    let mut c = s.client();
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["provider_address_refused"]);
    assert_eq!(idp.paths(), Vec::<String>::new());

    // Discovery naming a private address for the keys (the allowance covers the
    // issuer's host and port only): the keys are never fetched.
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    idp.patch_discovery(json!({ "jwks_uri": "https://192.168.10.20/jwks" }));
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-z", "z@example.net")).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["provider_address_refused"]);
    assert!(!idp.paths().iter().any(|p| p == "/idp/jwks"));

    // The same host on another port, and plain HTTP: refused too.
    for (i, jwks) in [
        "https://127.0.0.1:1/idp/jwks".to_owned(),
        format!("http://127.0.0.1:{}/idp/jwks", idp.port),
    ]
    .into_iter()
    .enumerate()
    {
        let idp = FakeIdp::start().await;
        let s = server(&idp).await;
        idp.patch_discovery(json!({ "jwks_uri": jwks }));
        let mut c = s.client();
        c.ip = SocketAddr::from(([203, 0, 113, 30 + u8::try_from(i).unwrap()], 40000));
        let r = sign_in_or_refused_at_start(&mut c, &idp).await;
        assert_refused(&r, &c);
        assert!(!idp.paths().iter().any(|p| p == "/idp/jwks"), "{jwks}");
    }
}

/// Like [`sign_in`], but the start may already be refused (an invalid discovery
/// document); returns the refusing answer.
async fn sign_in_or_refused_at_start(c: &mut Client<'_>, idp: &FakeIdp) -> Res {
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    let to = location(&r);
    if !to.starts_with("https://127.0.0.1") {
        return r;
    }
    let code = idp.authorize(&to);
    idp.set_next(Spec::person("sub-p", "p@example.net"));
    c.get(&format!(
        "/auth/oidc/{SLUG}/callback?code={code}&state={}",
        query(&to, "state")
    ))
    .await
}

#[tokio::test]
async fn the_second_step_is_asked_when_the_setting_is_on() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": "everyone", "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": true, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(location(&r), "/");
    assert!(c.cookies.contains_key(PENDING));
    assert!(!c.cookies.contains_key(SESSION));
    let r = c.get("/api/v1/auth/two-step").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Not signed in yet.
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn single_sign_on_sessions_cannot_use_mail() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    session(&mut c).await;
    for path in ["/api/v1/mail/accounts", "/api/v1/mail/limits"] {
        let r = c.get(path).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
    }
    // Mailbox Login cannot be used to take over the person either.
    let mut m = s.client();
    m.ip = SocketAddr::from(([203, 0, 113, 15], 40000));
    let r = m.login_mailbox("sam@example.net", "anything").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn the_secret_and_tokens_are_never_shown_or_stored_in_the_clear() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = s.client();
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let settings = a.get("/api/v1/admin/settings/sign-in").await;
    assert_eq!(
        settings.json()["singleSignOn"]["providers"][0]["clientSecretSet"],
        true,
        "{}",
        settings.body
    );
    a.get("/api/v1/admin/audit-log?limit=200").await;
    a.get("/api/v1/auth/methods").await;
    session(&mut c).await;
    let issued = idp.issued();
    assert_eq!(issued.len(), 1);
    let secrets = [
        CLIENT_SECRET,
        issued[0].as_str(),
        "access-token-not-kept",
        "refresh-token-not-kept",
    ];
    for log in c.log.iter().chain(a.log.iter()) {
        for secret in secrets {
            assert!(!log.contains(secret), "{secret} in {log}");
        }
    }
    let mut files = Vec::new();
    for e in std::fs::read_dir(s.dir.path()).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            files.push(std::fs::read(&p).unwrap());
        }
    }
    assert_ne!(files.len(), 0);
    for bytes in files {
        for secret in secrets {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{secret} stored in the clear"
            );
        }
    }
}

#[tokio::test]
async fn methods_and_start_need_a_public_url() {
    let idp = FakeIdp::start().await;
    let s = TestServer::builder()
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(std::slice::from_ref(&idp.cert)).unwrap(),
            ..MailOptions::default()
        })
        .build();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c.post("/api/v1/setup/complete", &setup_body(&idp)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = s.client();
    let m = c.get("/api/v1/auth/methods").await.json();
    assert_eq!(m["singleSignOn"]["providers"][0]["available"], false, "{m}");
    let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
    assert_refused(&r, &c);
    assert_eq!(idp.paths(), Vec::<String>::new());

    // With the public URL the button is available.
    let s = server(&idp).await;
    let m = s.client().get("/api/v1/auth/methods").await.json();
    assert_eq!(m["singleSignOn"]["providers"][0]["available"], true, "{m}");
    // An unknown provider is refused the same way.
    let mut c = s.client();
    let r = c.get("/auth/oidc/nobody/start").await;
    assert_refused(&r, &c);
}

/// A start from another site (`Sec-Fetch-Site: cross-site`) is refused before
/// anything is fetched or stored; a start from this site, typed in, or from a
/// browser that does not send the header goes ahead.
#[tokio::test]
async fn a_cross_site_start_is_refused() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let start = format!("/auth/oidc/{SLUG}/start");
    let mut c = s.client();
    let r = c
        .send(
            Method::GET,
            &start,
            None,
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["cross_site_start"]);
    assert!(idp.paths().is_empty(), "{:?}", idp.paths());
    for (i, site) in ["same-origin", "none", "same-site", ""]
        .into_iter()
        .enumerate()
    {
        let mut d = s.client();
        d.ip = SocketAddr::from(([203, 0, 113, 50 + u8::try_from(i).unwrap()], 40000));
        let extra: &[(&str, &str)] = if site.is_empty() {
            &[]
        } else {
            &[("sec-fetch-site", site)]
        };
        let r = d.send(Method::GET, &start, None, extra).await;
        assert!(
            location(&r).starts_with("https://127.0.0.1"),
            "{site}: {r:?}"
        );
    }
}

/// A discovery failure is remembered for a short while: starts meanwhile are
/// refused without asking the provider again.
#[tokio::test]
async fn a_failed_discovery_is_not_asked_again_at_once() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    idp.patch_discovery(json!({ "issuer": "https://elsewhere.example/" }));
    let start = format!("/auth/oidc/{SLUG}/start");
    let fetched = |idp: &FakeIdp| {
        idp.paths()
            .iter()
            .filter(|p| p.ends_with("/.well-known/openid-configuration"))
            .count()
    };
    for i in 0..3u8 {
        let mut c = s.client();
        c.ip = SocketAddr::from(([203, 0, 113, 60 + i], 40000));
        let r = c.get(&start).await;
        assert_refused(&r, &c);
    }
    assert_eq!(fetched(&idp), 1);
    // Later it is asked again.
    s.clock.advance(11);
    let mut c = s.client();
    c.ip = SocketAddr::from(([203, 0, 113, 70], 40000));
    let r = c.get(&start).await;
    assert_refused(&r, &c);
    assert_eq!(fetched(&idp), 2);
}

// ---------------------------------------------------------------------------
// Re-link (Administration · Single Sign-On)
// ---------------------------------------------------------------------------

const PAGE: &str = "/api/v1/admin/single-sign-on";
const SIGNED_IN: &str = "/";

/// A browser at its own address (the start and callback are throttled per address).
fn browser(s: &TestServer, n: u8) -> Client<'_> {
    let mut c = s.client();
    c.ip = SocketAddr::from(([192, 0, 2, n], 40000));
    c
}

/// A token for `sub` and `email`, issued now by the test clock.
fn token(s: &TestServer, sub: &str, email: &str) -> Spec {
    let mut spec = Spec::person(sub, email);
    spec.at = s.clock.now();
    spec
}

/// Changes the provider's issuer away and back, acknowledging that its links go:
/// everyone who signed in with it is no longer linked.
async fn change_issuer_and_back(a: &mut Client<'_>, idp: &FakeIdp) {
    // An issuer change needs "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["removeIdentityLinks"] = json!(true);
    for issuer in [format!("{}2", idp.issuer()), idp.issuer()] {
        body["singleSignOn"]["providers"][0]["issuer"] = json!(issuer);
        body["singleSignOn"]["providers"][0]["clientSecret"] = json!(CLIENT_SECRET);
        let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}

/// The provider of the page and the person with `email` on it (`null` if not listed).
async fn row(a: &mut Client<'_>, email: &str) -> (String, Value) {
    let page = a.get(PAGE).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let page = page.json();
    let p = &page["providers"][0];
    let person = p["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["email"] == email)
        .cloned()
        .unwrap_or(Value::Null);
    (p["id"].as_str().unwrap().to_owned(), person)
}

async fn person_id(s: &TestServer, email: &str) -> String {
    let email = email.to_owned();
    s.state
        .db()
        .call(move |c| {
            Ok(c.query_row(
                "SELECT public_id FROM users WHERE email = ?1",
                [email],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
}

async fn allow(a: &mut Client<'_>, s: &TestServer, email: &str) -> Res {
    let (provider, _) = row(a, email).await;
    let id = person_id(s, email).await;
    a.post(
        &format!("{PAGE}/providers/{provider}/people/{id}/allow-relink"),
        &json!({}),
    )
    .await
}

async fn cancel(a: &mut Client<'_>, s: &TestServer, email: &str) -> Res {
    let (provider, _) = row(a, email).await;
    let id = person_id(s, email).await;
    a.post(
        &format!("{PAGE}/providers/{provider}/people/{id}/cancel-relink"),
        &json!({}),
    )
    .await
}

async fn audit_entries(a: &mut Client<'_>) -> Vec<Value> {
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    log["entries"].as_array().unwrap().clone()
}

async fn sql(s: &TestServer, sql: &str) {
    let sql = sql.to_owned();
    s.state
        .db()
        .call(move |c| Ok(c.batch(&sql)?))
        .await
        .unwrap();
}

/// Who the browser is signed in as.
async fn signed_in_as(c: &mut Client<'_>) -> String {
    let me = session(c).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    me.json()["user"]["email"].as_str().unwrap().to_owned()
}

/// Sam signed in once, then the issuer changed: Sam is not linked.
async fn stranded(idp: &FakeIdp) -> TestServer {
    let s = server(idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    change_issuer_and_back(&mut a, idp).await;
    drop(a);
    drop(c);
    s
}

const SAM: &str = "sam@example.net";

#[tokio::test]
async fn an_allowed_person_re_links_once_after_an_issuer_change() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    assert_eq!(sam["unlinkedAt"], NOW);
    assert_eq!(sam["lastSignInAt"], NOW);
    assert_eq!(sam["relinkBlocked"], Value::Null);

    // Before it is allowed: refused like any existing account.
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_refused(&r, &c);

    // Allowing needs a fresh "Confirm It Is You".
    let r = allow(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.code(), "confirm_required");
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = allow(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");
    assert_eq!(sam["relinkAllowedBy"], ADMIN_EMAIL);
    assert_eq!(sam["relinkExpiresAt"], NOW + 7 * 86_400);

    // The next sign-in with Sam's verified address (any case) is linked to Sam.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", "Sam@Example.NET")).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, SAM);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "linked", "{sam}");
    assert_eq!(sam["relinked"], true);

    // Recorded: who allowed it for whom, and the re-link.
    let log = audit_entries(&mut a).await;
    let allowed = log
        .iter()
        .find(|e| e["action"] == "sso.relink_allowed")
        .unwrap();
    assert_eq!(allowed["actor"], ADMIN_EMAIL);
    assert_eq!(allowed["details"]["target"], SAM);
    let relinked = log.iter().find(|e| e["action"] == "sso.relinked").unwrap();
    assert_eq!(relinked["actor"], SAM);

    // It worked once: another subject with Sam's address is refused.
    let mut c = browser(&s, 4);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-3", SAM)).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("account_exists")
    );
    // The re-linked subject signs in as usual.
    let mut c = browser(&s, 5);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_signed_in(&r, &c);
}

#[tokio::test]
async fn an_expired_permission_is_refused_and_swept() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    s.clock.advance(7 * 86_400);
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("account_exists")
    );
    let mut a = admin(&s).await;
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
}

#[tokio::test]
async fn re_link_needs_email_verified_exactly_true() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    // The provider does not require verified addresses for anything else.
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"][0]["requireVerifiedEmail"] = json!(false);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);

    let mut unverified = token(&s, "sub-sam-2", SAM);
    unverified.email_verified = false;
    let mut as_text = token(&s, "sub-sam-2", SAM);
    as_text.verified_claim = Some(json!("true"));
    let mut missing = token(&s, "sub-sam-2", SAM);
    missing.verified_claim = Some(Value::Null);
    for (i, spec) in [unverified, as_text, missing].into_iter().enumerate() {
        let mut c = browser(&s, 10 + u8::try_from(i).unwrap());
        let r = sign_in(&mut c, &idp, spec).await;
        assert_refused(&r, &c);
    }
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
}

#[tokio::test]
async fn another_address_does_not_use_the_permission() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    for (n, (sub, email)) in [("sub-sam", SAM), ("sub-kim", "kim@example.net")]
        .into_iter()
        .enumerate()
    {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, Spec::person(sub, email)).await;
        assert_signed_in(&r, &c);
    }
    let mut a = admin(&s).await;
    change_issuer_and_back(&mut a, &idp).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    // Kim was not allowed.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim-2", "kim@example.net")).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");
}

#[tokio::test]
async fn another_issuer_or_client_id_change_withdraws_the_permission() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    change_issuer_and_back(&mut a, &idp).await;
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_refused(&r, &c);
    // A client id change does too.
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"][0]["clientId"] = json!("other-client");
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    let page = a.get(PAGE).await.json();
    assert!(page["providers"][0]["clientIdChangedAt"].is_i64(), "{page}");
    assert!(page["providers"][0]["issuerChangedAt"].is_i64(), "{page}");
}

/// An administrator created by single sign-on, without a password, whose link to
/// the provider was removed.
async fn add_sso_administrator(s: &TestServer) {
    sql(
        s,
        "INSERT INTO users (public_id, email, name, role, created_at, updated_at, origin)
         VALUES ('pub-casey', 'casey@example.net', 'Casey Ford', 'administrator', 1, 1,
                 'single_sign_on');
         INSERT INTO sso_link_history (user_id, provider_id, unlinked_at)
         SELECT u.id, p.public_id, 1 FROM users u, sso_providers p
          WHERE u.email = 'casey@example.net'",
    )
    .await;
}

#[tokio::test]
async fn administrators_re_link_only_while_allowed() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    add_sso_administrator(&s).await;
    let casey = "casey@example.net";
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let (_, row_casey) = row(&mut a, casey).await;
    assert_eq!(row_casey["relinkBlocked"], "administrator", "{row_casey}");
    let r = allow(&mut a, &s, casey).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Allow Administrators on: allowed.
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = allow(&mut a, &s, casey).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Off again before it is used: refused when used, and kept.
    body["singleSignOn"]["allowAdministrators"] = json!(false);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-casey", casey)).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("administrator")
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        1
    );

    // On again: it works.
    a.confirm_password(ADMIN_PASSWORD).await;
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-casey", casey)).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, casey);
}

#[tokio::test]
async fn only_people_created_by_single_sign_on_without_a_password_can_be_allowed() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    s.add_user("bea@example.com", common::USER_PASSWORD).await;
    sql(
        &s,
        "INSERT INTO users (public_id, email, name, role, created_at, updated_at, origin)
         VALUES ('pub-mo', 'mo@example.net', 'Mo', 'user', 1, 1, 'mailbox_login')",
    )
    .await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    for email in ["bea@example.com", "mo@example.net", ADMIN_EMAIL] {
        let r = allow(&mut a, &s, email).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{email}: {}", r.body);
        let (_, listed) = row(&mut a, email).await;
        assert_eq!(listed, Value::Null, "{email} is listed");
    }
    // A person created by single sign-on who has a WeMailIt password, whose
    // link an administrator's issuer change removed: since security review M2
    // they may be allowed, so that they can link it again themselves from
    // Settings → Sign-In Methods (a single sign-on sign-in still refuses them).
    sql(
        &s,
        "INSERT INTO password_credentials (user_id, phc, changed_at)
         SELECT id, 'x', 1 FROM users WHERE email = 'sam@example.net'",
    )
    .await;
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["relinkBlocked"], Value::Null, "{sam}");
    let r = allow(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Unknown people and providers.
    let (provider, _) = row(&mut a, SAM).await;
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/people/nobody/allow-relink"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = a
        .post(
            &format!("{PAGE}/providers/nothing/allow-relink-all"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Only Sam's.
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        1
    );
}

#[tokio::test]
async fn cancel_and_disable_withdraw_the_permission() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    // Cancelling needs no proof.
    let mut b = admin(&s).await;
    let r = cancel(&mut b, &s, SAM).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_, sam) = row(&mut b, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    assert_eq!(sam["relinkCancelledBy"], ADMIN_EMAIL);
    assert!(audit_entries(&mut b)
        .await
        .iter()
        .any(|e| e["action"] == "sso.relink_cancelled" && e["details"]["target"] == SAM));
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_refused(&r, &c);
    // Nothing left to cancel.
    let r = cancel(&mut b, &s, SAM).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Disabling the person withdraws it; they cannot be allowed while disabled.
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    sql(
        &s,
        "UPDATE users SET disabled = TRUE WHERE email = 'sam@example.net'",
    )
    .await;
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    let r = allow(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // Nobody is deleted.
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
}

#[tokio::test]
async fn parallel_callbacks_use_the_permission_once() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let mut urls = Vec::new();
    let mut browsers = [browser(&s, 2), browser(&s, 3)];
    for (i, c) in browsers.iter_mut().enumerate() {
        let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
        let to = location(&r);
        let code = idp.authorize(&to);
        idp.set_for(&code, token(&s, &format!("sub-race-{i}"), SAM));
        urls.push(format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state={}",
            query(&to, "state")
        ));
    }
    let (first, second) = browsers.split_at_mut(1);
    let (r1, r2) = tokio::join!(first[0].get(&urls[0]), second[0].get(&urls[1]));
    let ok = [&r1, &r2]
        .iter()
        .filter(|r| location(r) == SIGNED_IN)
        .count();
    assert_eq!(ok, 1, "{r1:?} {r2:?}");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
}

#[tokio::test]
async fn a_subject_linked_to_someone_else_is_not_moved() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    // Kim signs in after the change: linked under the current issuer.
    let mut k = browser(&s, 2);
    let r = sign_in(&mut k, &idp, token(&s, "sub-kim", "kim@example.net")).await;
    assert_signed_in(&r, &k);
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    // Kim's subject, Sam's verified address: still Kim, Sam's permission untouched.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim", SAM)).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, "kim@example.net");
    // With Kim disabled: refused, and still not Sam.
    sql(
        &s,
        "UPDATE users SET disabled = TRUE WHERE email = 'kim@example.net'",
    )
    .await;
    let mut c = browser(&s, 4);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim", SAM)).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("disabled")
    );
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");
}

#[tokio::test]
async fn allow_for_all_leaves_out_administrators_and_needs_proof() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    for (n, (sub, email)) in [("sub-sam", SAM), ("sub-kim", "kim@example.net")]
        .into_iter()
        .enumerate()
    {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, Spec::person(sub, email)).await;
        assert_signed_in(&r, &c);
    }
    add_sso_administrator(&s).await;
    let mut a = admin(&s).await;
    change_issuer_and_back(&mut a, &idp).await;
    // A new session, without the proof the issuer change needed.
    let mut a = admin(&s).await;
    let (provider, _) = row(&mut a, SAM).await;
    let url = format!("{PAGE}/providers/{provider}/allow-relink-all");
    let r = a.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["allowed"], 2);
    assert_eq!(body["leftOut"], 1);
    let people = body["singleSignOn"]["providers"][0]["people"]
        .as_array()
        .unwrap()
        .clone();
    let status = |email: &str| {
        people.iter().find(|p| p["email"] == email).unwrap()["status"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(status(SAM), "relink_allowed");
    assert_eq!(status("kim@example.net"), "relink_allowed");
    assert_eq!(status("casey@example.net"), "not_linked");
    // One entry for the whole action, with the count and the people.
    let log = audit_entries(&mut a).await;
    let allowed: Vec<&Value> = log
        .iter()
        .filter(|e| e["action"] == "sso.relink_allowed")
        .collect();
    assert_eq!(allowed.len(), 1, "{allowed:?}");
    let d = &allowed[0]["details"];
    assert_eq!(allowed[0]["actor"], ADMIN_EMAIL);
    assert_eq!(d["bulk"], true);
    assert_eq!(d["allowed"], 2);
    assert_eq!(d["leftOut"], 1);
    assert_eq!(d["provider"], SLUG);
    assert_eq!(d["targets"], json!([SAM, "kim@example.net"]));
    assert_eq!(d["targetsTruncated"], false);
}

#[tokio::test]
async fn the_page_never_shows_the_secret_or_subjects() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut k = browser(&s, 2);
    let r = sign_in(&mut k, &idp, token(&s, "sub-kim", "kim@example.net")).await;
    assert_signed_in(&r, &k);
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let page = a.get(PAGE).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    for hidden in [CLIENT_SECRET, "sub-sam", "sub-kim", "subject"] {
        assert!(!page.body.contains(hidden), "{hidden} in {}", page.body);
    }
    let p = &page.json()["providers"][0];
    assert_eq!(p["clientSecretSet"], true);
    assert_eq!(
        p["redirectUri"],
        format!("{PUBLIC_URL}/auth/oidc/{SLUG}/callback")
    );
    assert_eq!(p["people"].as_array().unwrap().len(), 2, "{p}");
    // Nor the audit log.
    let log = a.get("/api/v1/admin/audit-log?limit=200").await;
    for hidden in [CLIENT_SECRET, "sub-sam", "sub-kim"] {
        assert!(!log.body.contains(hidden), "{hidden} in the audit log");
    }
}

/// Changes the first provider of the sign-in settings with `f` and saves them.
async fn change_provider(a: &mut Client<'_>, f: impl FnOnce(&mut Value)) -> Res {
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    f(&mut body["singleSignOn"]["providers"][0]);
    a.put("/api/v1/admin/settings/sign-in", &body).await
}

/// `spec` with more claims.
fn with_claims(mut spec: Spec, extra: Value) -> Spec {
    spec.extra = extra;
    spec
}

#[tokio::test]
async fn re_link_uses_the_verified_email_claim_whatever_claim_is_configured() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = change_provider(&mut a, |p| p["emailClaim"] = json!("preferred_username")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);

    // Sam's address only in the configured claim (which `email_verified` says
    // nothing about); the verified `email` is someone else's: refused.
    let mut c = browser(&s, 2);
    let spec = with_claims(
        token(&s, "sub-mallory", "mallory@example.org"),
        json!({ "preferred_username": SAM }),
    );
    let r = sign_in(&mut c, &idp, spec).await;
    assert_refused(&r, &c);
    // No `email` claim at all: refused too.
    let mut c = browser(&s, 3);
    let mut spec = with_claims(
        token(&s, "sub-mallory", SAM),
        json!({ "preferred_username": SAM }),
    );
    spec.email = None;
    let r = sign_in(&mut c, &idp, spec).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");

    // Sam's verified `email`, whatever the configured claim holds: re-linked.
    let mut c = browser(&s, 4);
    let spec = with_claims(
        token(&s, "sub-sam-2", SAM),
        json!({ "preferred_username": "sam.r" }),
    );
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, SAM);
}

#[tokio::test]
async fn a_configured_claim_other_than_email_must_match_the_verified_email() {
    let idp = FakeIdp::start().await;
    let mut body = setup_body(&idp);
    body["signInMethods"]["singleSignOn"]["providers"][0]["emailClaim"] =
        json!("preferred_username");
    let s = server_with(&idp, body).await;
    // `email_verified` vouches for `email`, not for `preferred_username`.
    let mut c = browser(&s, 1);
    let spec = with_claims(
        token(&s, "sub-lee", "lee@example.org"),
        json!({ "preferred_username": "boss@example.org" }),
    );
    let r = sign_in(&mut c, &idp, spec).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, vec!["email_claim_unverified"]);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
    // The same address in both (any case): created with it.
    let mut c = browser(&s, 2);
    let spec = with_claims(
        token(&s, "sub-lee", "Lee@Example.org"),
        json!({ "preferred_username": "lee@example.org" }),
    );
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, "lee@example.org");
}

#[tokio::test]
async fn changing_who_a_provider_lets_in_needs_proof_and_an_email_claim_change_withdraws_permissions(
) {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let allowances = "SELECT count(*) FROM sso_relink_allowances";

    // Without a fresh "Confirm It Is You": refused, nothing saved.
    let mut b = admin(&s).await;
    for change in [
        json!({ "emailClaim": "preferred_username" }),
        json!({ "requireVerifiedEmail": false }),
        json!({ "newPeople": "administrator_added_only" }),
    ] {
        let r = change_provider(&mut b, |p| {
            for (k, v) in change.as_object().unwrap() {
                p[k] = v.clone();
            }
        })
        .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "confirm_required"),
            "{change}: {}",
            r.body
        );
    }
    let current = b.get("/api/v1/admin/settings/sign-in").await.json();
    let p = &current["singleSignOn"]["providers"][0];
    assert_eq!(
        (
            &p["emailClaim"],
            &p["requireVerifiedEmail"],
            &p["newPeople"]
        ),
        (
            &json!("email"),
            &json!(true),
            &json!("create_automatically")
        )
    );
    // Other changes need none.
    let r = change_provider(&mut b, |p| p["buttonName"] = json!("Example Login")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, allowances).await, 1);

    // With it: saved. Only an email claim change withdraws the permission.
    b.confirm_password(ADMIN_PASSWORD).await;
    let r = change_provider(&mut b, |p| p["requireVerifiedEmail"] = json!(false)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, allowances).await, 1);
    let r = change_provider(&mut b, |p| p["emailClaim"] = json!("preferred_username")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, allowances).await, 0);
    let (_, sam) = row(&mut b, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
}

#[tokio::test]
async fn only_people_whose_link_to_this_provider_was_removed_can_be_allowed() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    // Lee: created by single sign-on, never linked to this provider.
    sql(
        &s,
        "INSERT INTO users (public_id, email, name, role, created_at, updated_at, origin)
         VALUES ('pub-lee', 'lee@example.net', 'Lee', 'user', 1, 1, 'single_sign_on')",
    )
    .await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let (_, lee) = row(&mut a, "lee@example.net").await;
    assert_eq!(lee, Value::Null, "{lee}");
    let r = allow(&mut a, &s, "lee@example.net").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Sam, whose link here was removed, linked to another provider since: not
    // listed here, and cannot be allowed here.
    sql(
        &s,
        "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name, issuer,
                                    client_id, scopes, email_claim, new_people,
                                    require_verified_email, created_at, updated_at)
         VALUES ('p-other', 'other', 1, 'generic', 'Other', 'https://other.example.com', 'c',
                 'openid', 'email', 'create_automatically', TRUE, 1, 1);
         INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         SELECT id, 'p-other', 'https://other.example.com', 'c', 'sub-o', 1
           FROM users WHERE email = 'sam@example.net'",
    )
    .await;
    let (provider, sam) = row(&mut a, SAM).await;
    assert_eq!(sam, Value::Null, "{sam}");
    let r = allow(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // The bulk action leaves both out.
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/allow-relink-all"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["allowed"], 0);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
}

/// "Admins can recover everything" (owner's decision, 2026-12-05): an
/// administrator on the recovery sign-in can allow one person to re-link.
/// Still a fresh proof, never yourself, audited with `fromRecoverySignIn`; not
/// for someone who is not an administrator. Allow All stays refused there.
#[tokio::test]
async fn the_recovery_sign_in_can_allow_one_person_to_re_link_but_not_all() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    // Someone who is not an administrator.
    s.add_user("bea@example.com", common::USER_PASSWORD).await;
    let mut bea = browser(&s, 8);
    let r = bea.login("bea@example.com", common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    bea.confirm_password(common::USER_PASSWORD).await;
    let provider = {
        let mut a = admin(&s).await;
        row(&mut a, SAM).await.0
    };
    let sam = person_id(&s, SAM).await;
    let one = format!("{PAGE}/providers/{provider}/people/{sam}/allow-relink");
    let r = bea.post(&one, &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );

    let mut rec = browser(&s, 9);
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    // Still needs a fresh "Confirm It Is You".
    let r = rec.post(&one, &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    rec.confirm_password(ADMIN_PASSWORD).await;
    // Never yourself.
    let me = person_id(&s, ADMIN_EMAIL).await;
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/people/{me}/allow-relink"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    // Allow All stays refused.
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/allow-relink-all"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    // Allowing Sam.
    let r = rec.post(&one, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_, row_sam) = row(&mut rec, SAM).await;
    assert_eq!(row_sam["status"], "relink_allowed", "{row_sam}");
    assert_eq!(row_sam["relinkAllowedBy"], ADMIN_EMAIL);
    let mut a = admin(&s).await;
    let log = audit_entries(&mut a).await;
    let allowed: Vec<&Value> = log
        .iter()
        .filter(|e| e["action"] == "sso.relink_allowed")
        .collect();
    assert_eq!(allowed.len(), 1, "{allowed:?}");
    assert_eq!(allowed[0]["actor"], ADMIN_EMAIL);
    assert_eq!(allowed[0]["details"]["target"], SAM);
    assert_eq!(allowed[0]["details"]["bulk"], false);
    assert_eq!(allowed[0]["details"]["fromRecoverySignIn"], true);
    // The permission works as any other: Sam re-links.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_signed_in(&r, &c);
}

/// Security review H1: the chain "point the provider elsewhere (or remove a
/// link), let administrators in, allow re-link, sign in as them" is closed
/// from the recovery sign-in. Nothing of single sign-on can change there, and
/// Allow Re-Link refuses an administrator; an ordinary person can still be
/// allowed, and settings outside single sign-on can still be saved.
#[tokio::test]
async fn the_recovery_sign_in_cannot_change_who_signs_in_as_whom_through_single_sign_on() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    // Another administrator.
    s.add_user("ada@example.com", common::USER_PASSWORD).await;
    sql(
        &s,
        "UPDATE users SET role = 'administrator' WHERE email = 'ada@example.com'",
    )
    .await;
    let mut rec = browser(&s, 9);
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    // Even with a fresh "Confirm It Is You".
    rec.confirm_password(ADMIN_PASSWORD).await;
    let before = rec.get("/api/v1/admin/settings/sign-in").await.json();
    let forbidden = |r: &Res, what: &str| {
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{what}: {}",
            r.body
        );
    };

    // 1. Point the provider at another identity provider, in either form.
    let r = change_provider(&mut rec, |p| {
        p["issuer"] = json!("https://attacker.example.com");
        p["clientSecret"] = json!("Another-Secret-Value");
    })
    .await;
    forbidden(&r, "issuer");
    for (field, value) in [
        ("clientId", json!("attacker-client")),
        ("clientSecret", json!("Another-Secret-Value")),
        ("emailClaim", json!("preferred_username")),
        ("requireVerifiedEmail", json!(false)),
        ("buttonName", json!("Sign In Here")),
    ] {
        let r = change_provider(&mut rec, |p| p[field] = value.clone()).await;
        forbidden(&r, field);
    }
    let (provider, _) = row(&mut rec, SAM).await;
    let sam = person_id(&s, SAM).await;
    let r = rec
        .put(
            &format!("{PAGE}/providers/{provider}"),
            &json!({
                "type": "generic", "buttonName": "Other SSO",
                "issuer": "https://attacker.example.com", "clientId": "c",
                "clientSecret": "Another-Secret-Value", "scopes": ["openid", "email"],
                "emailClaim": "email", "newPeople": "create_automatically",
                "requireVerifiedEmail": true, "privateNetwork": false,
                "allowAdministrators": true, "removeIdentityLinks": true
            }),
        )
        .await;
    forbidden(&r, "change provider");
    // Adding, removing or turning off a provider.
    let current = rec.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "generic", "buttonName": "Other SSO",
                      "issuer": "https://attacker.example.com", "clientId": "c",
                      "clientSecret": "Another-Secret-Value",
                      "emailClaim": "email", "newPeople": "create_automatically",
                      "requireVerifiedEmail": true, "privateNetwork": false }));
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    forbidden(&r, "add provider");
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["enabled"] = json!(false);
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    forbidden(&r, "single sign-on off");
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/remove"),
            &json!({ "removeIdentityLinks": true }),
        )
        .await;
    forbidden(&r, "remove provider");
    // ... or remove one person's link.
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/people/{sam}/remove-link"),
            &json!({}),
        )
        .await;
    forbidden(&r, "remove link");

    // 2. Let administrators in.
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    forbidden(&r, "allow administrators");

    // 3. Allow an administrator to re-link: refused, whatever "Allow
    // Administrators" says.
    let ada = person_id(&s, "ada@example.com").await;
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/people/{ada}/allow-relink"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    assert!(r.body.contains("an administrator"), "{}", r.body);

    // Nothing of single sign-on changed.
    let after = rec.get("/api/v1/admin/settings/sign-in").await.json();
    assert_eq!(after["singleSignOn"], before["singleSignOn"]);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );

    // Settings outside single sign-on can still be saved.
    let mut body = sign_in_body(&current);
    body["localAccounts"]["selfRegistration"] = json!(true);
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["singleSignOn"], before["singleSignOn"]);
    // And an ordinary person can still be allowed to re-link.
    let r = allow(&mut rec, &s, SAM).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Allow All from the recovery sign-in, and a normal session's single allow
/// recording `fromRecoverySignIn: false`.
#[tokio::test]
async fn the_recovery_sign_in_cannot_allow_everyone_to_re_link() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    {
        let mut a = admin(&s).await;
        a.confirm_password(ADMIN_PASSWORD).await;
        assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
        let log = audit_entries(&mut a).await;
        let allowed = log
            .iter()
            .find(|e| e["action"] == "sso.relink_allowed")
            .unwrap();
        assert_eq!(allowed["details"]["fromRecoverySignIn"], false);
        assert_eq!(cancel(&mut a, &s, SAM).await.status, StatusCode::OK);
    }
    let mut rec = browser(&s, 9);
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    // Even with a fresh "Confirm It Is You".
    rec.confirm_password(ADMIN_PASSWORD).await;
    let (provider, _) = row(&mut rec, SAM).await;
    let r = rec
        .post(
            &format!("{PAGE}/providers/{provider}/allow-relink-all"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
}

#[tokio::test]
async fn removing_a_provider_with_links_needs_the_acknowledgement_and_deletes_them() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"] = json!({ "enabled": false, "providers": [] });
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(
        r.body.contains("removes 1 single sign-on identity link."),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    body["singleSignOn"]["removeIdentityLinks"] = json!(true);
    // Removing a provider needs "Confirm It Is You" (after the acknowledgement).
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
}

/// Turns two-step verification on for `email` with a known secret.
async fn give_two_step(s: &TestServer, email: &str) -> Vec<u8> {
    let secret = vec![0x5a; 20];
    let (email, plain, st) = (email.to_owned(), secret.clone(), s.state.clone());
    s.state
        .db()
        .call(move |c| {
            let (id, public_id): (i64, String) = c.query_row(
                "SELECT id, public_id FROM users WHERE email = ?1",
                [&email],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let slot = wemailit_server::two_step::secret_slot(&public_id);
            let sealed = st.keys().seal(&slot, &plain)?;
            wemailit_server::store::put_two_step_credential(c, id, &sealed, 0, 1)?;
            Ok(())
        })
        .await
        .unwrap();
    secret
}

/// Enters the code `offset` steps from now at the browser's pending sign-in.
async fn enter_code(c: &mut Client<'_>, secret: &[u8], offset: i64) -> Res {
    let pending = c.get("/api/v1/auth/two-step").await;
    if pending.status == StatusCode::OK {
        c.csrf = pending.json()["csrfToken"].as_str().map(str::to_owned);
    }
    let step = wemailit_server::two_step::step_at(c.server.clock.now()) + offset;
    let code = wemailit_server::two_step::code_at(secret, step);
    c.post("/api/v1/auth/two-step/code", &json!({ "code": code }))
        .await
}

#[tokio::test]
async fn a_re_link_is_made_only_when_the_second_step_is_done() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let secret = give_two_step(&s, SAM).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": "optional", "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": true, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);

    // Two browsers sign in at the provider as Sam: both wait for the second step.
    let mut b1 = browser(&s, 2);
    let r = sign_in(&mut b1, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_eq!(location(&r), SIGNED_IN);
    assert!(b1.cookies.contains_key(PENDING) && !b1.cookies.contains_key(SESSION));
    let mut b2 = browser(&s, 3);
    let r = sign_in(&mut b2, &idp, token(&s, "sub-sam-3", SAM)).await;
    assert!(b2.cookies.contains_key(PENDING), "{r:?}");
    // Nothing is linked or used up yet: a sign-in abandoned here changes nothing.
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        1
    );
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "relink_allowed", "{sam}");

    // The first to finish is linked to Sam and uses the permission up.
    let r = enter_code(&mut b1, &secret, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b1).await, SAM);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM sso_identities WHERE subject = 'sub-sam-2'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
    let used = count(&s, "SELECT last_step FROM two_step_credentials").await;

    // The other cannot finish: refused before its code is checked, so that code
    // is not used up; nothing else is linked.
    let r = enter_code(&mut b2, &secret, 1).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT last_step FROM two_step_credentials").await,
        used
    );
    assert_eq!(session(&mut b2).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    let log = audit_entries(&mut a).await;
    assert!(
        log.iter()
            .any(|e| e["action"] == "auth.sso_refused"
                && e["details"]["reason"] == "relink_unavailable"),
        "{log:?}"
    );
    assert_eq!(
        log.iter().filter(|e| e["action"] == "sso.relinked").count(),
        1
    );
}

#[tokio::test]
async fn a_settings_change_during_the_callback_is_refused() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    // The client id changes while the provider answers the token request.
    let db = s.state.db().clone();
    idp.on_token(Box::new(move || {
        db.call_sync(|c| Ok(c.batch("UPDATE sso_providers SET client_id = 'other-client'")?))
            .unwrap();
    }));
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_refused(&r, &c);
    // Single sign-on turned off meanwhile.
    sql(&s, "UPDATE sso_providers SET client_id = 'wemailit'").await;
    let db = s.state.db().clone();
    idp.on_token(Box::new(move || {
        db.call_sync(|c| {
            Ok(c.batch(
                "UPDATE sign_in_methods
                    SET settings = jsonb_set(settings::jsonb, '{enabled}', 'false')::text
                  WHERE method = 'single_sign_on'",
            )?)
        })
        .unwrap();
    }));
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim", "kim@example.net")).await;
    assert_refused(&r, &c);
    // Both recorded (merged into one entry with a count).
    assert_eq!(refusals(&s).await, vec!["settings_changed"]);
    assert_eq!(
        count(
            &s,
            "SELECT (details::jsonb ->> 'count')::bigint FROM audit_log
              WHERE action = 'auth.sso_refused'"
        )
        .await,
        2
    );
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
}

#[tokio::test]
async fn non_ascii_addresses_never_create_or_re_link() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let kim = "kim@example.net";
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-kim", kim)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    change_issuer_and_back(&mut a, &idp).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(allow(&mut a, &s, kim).await.status, StatusCode::OK);
    // The Kelvin sign (U+212A) is not `k`, whatever Unicode lowercasing says.
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-k", "\u{212A}im@example.net")).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    let (_, row_kim) = row(&mut a, kim).await;
    assert_eq!(row_kim["status"], "relink_allowed", "{row_kim}");
    // A non-ASCII address creates nobody.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-u", "\u{fc}nal@example.org")).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("email_not_ascii")
    );
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
}

// ---------------------------------------------------------------------------
// Change Provider, Remove Provider, Remove Link, Add Person
// ---------------------------------------------------------------------------

/// The page's first provider as a Change Provider body.
fn edit_body(page: &Value) -> Value {
    let p = &page["providers"][0];
    json!({
        "type": p["type"], "buttonName": p["buttonName"], "issuer": p["issuer"],
        "clientId": p["clientId"], "scopes": p["scopes"], "emailClaim": p["emailClaim"],
        "newPeople": p["newPeople"], "requireVerifiedEmail": p["requireVerifiedEmail"],
        "privateNetwork": p["privateNetwork"],
        "allowAdministrators": page["allowAdministrators"],
    })
}

/// The first provider's id.
async fn provider_id(a: &mut Client<'_>) -> String {
    let page = a.get(PAGE).await.json();
    page["providers"][0]["id"].as_str().unwrap().to_owned()
}

/// Sends the first provider, changed by `f`, to `PUT …/providers/{id}` (or, with
/// `check`, to `POST …/check`).
async fn edit_at(a: &mut Client<'_>, check: bool, f: impl FnOnce(&mut Value)) -> Res {
    let page = a.get(PAGE).await.json();
    let id = page["providers"][0]["id"].as_str().unwrap().to_owned();
    let mut body = edit_body(&page);
    f(&mut body);
    if check {
        a.post(&format!("{PAGE}/providers/{id}/check"), &body).await
    } else {
        a.put(&format!("{PAGE}/providers/{id}"), &body).await
    }
}

async fn edit(a: &mut Client<'_>, f: impl FnOnce(&mut Value)) -> Res {
    edit_at(a, false, f).await
}

async fn check(a: &mut Client<'_>, f: impl FnOnce(&mut Value)) -> Value {
    let r = edit_at(a, true, f).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

async fn remove_provider(a: &mut Client<'_>, acknowledged: bool) -> Res {
    let id = provider_id(a).await;
    a.post(
        &format!("{PAGE}/providers/{id}/remove"),
        &json!({ "removeIdentityLinks": acknowledged }),
    )
    .await
}

async fn remove_link(a: &mut Client<'_>, s: &TestServer, email: &str) -> Res {
    let provider = provider_id(a).await;
    let id = person_id(s, email).await;
    a.post(
        &format!("{PAGE}/providers/{provider}/people/{id}/remove-link"),
        &json!({}),
    )
    .await
}

async fn add_person(a: &mut Client<'_>, name: &str, email: &str) -> Res {
    let provider = provider_id(a).await;
    a.post(
        &format!("{PAGE}/providers/{provider}/invitations"),
        &json!({ "name": name, "email": email }),
    )
    .await
}

/// The first provider's invitations on the page.
async fn invitations(a: &mut Client<'_>) -> Vec<Value> {
    let page = a.get(PAGE).await.json();
    page["providers"][0]["invitations"]
        .as_array()
        .unwrap()
        .clone()
}

/// The provider set to "Only People An Administrator Has Added", by an
/// administrator who confirmed it is them.
async fn admin_added_only(s: &TestServer) -> Client<'_> {
    let mut a = admin(s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(&mut a, |p| {
        p["newPeople"] = json!("administrator_added_only");
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a
}

const LEE: &str = "lee@example.net";

#[tokio::test]
async fn changing_a_provider_keeps_the_secret_unless_replaced_and_never_shows_it() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let secret_at = "SELECT updated_at FROM encrypted_secrets WHERE name LIKE 'sso_provider/%'";
    let before = count(&s, secret_at).await;
    // A button name change needs no "Confirm It Is You" and keeps the secret.
    s.clock.advance(60);
    let r = edit(&mut a, |p| p["buttonName"] = json!("Example Login")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!r.body.contains(CLIENT_SECRET));
    let p = &r.json()["providers"][0];
    assert_eq!(p["buttonName"], "Example Login");
    assert_eq!(p["clientSecretSet"], true);
    assert_eq!(p["slug"], SLUG);
    assert_eq!(count(&s, secret_at).await, before);
    // The kept secret still works.
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    // A new secret replaces it, and is recorded only as replaced.
    let r = edit(&mut a, |p| p["clientSecret"] = json!("a-new-client-secret")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!r.body.contains("a-new-client-secret"));
    assert!(count(&s, secret_at).await > before);
    let log = audit_entries(&mut a).await;
    let changed: Vec<&Value> = log
        .iter()
        .filter(|e| e["action"] == "sso.provider_changed")
        .collect();
    assert_eq!(changed.len(), 2, "{changed:?}");
    assert_eq!(
        changed[0]["details"]["providers"]["secretsReplaced"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let all = a.get("/api/v1/admin/audit-log?limit=200").await.body;
    assert!(!all.contains("a-new-client-secret") && !all.contains(CLIENT_SECRET));
    // Links and sessions stay through both.
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
}

#[tokio::test]
async fn provider_field_errors_name_the_form_fields() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let r = edit(&mut a, |p| {
        p["buttonName"] = json!(" ");
        p["clientId"] = json!("");
        p["issuer"] = json!("http://sso.example.com/");
        p["scopes"] = json!(["email"]);
    })
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let fields = r.field_errors();
    for f in ["buttonName", "clientId", "issuer", "scopes"] {
        assert!(fields.iter().any(|x| x == f), "{f} in {fields:?}");
    }
    // The check answers the same.
    let r = edit_at(&mut a, true, |p| {
        p["issuer"] = json!("http://sso.example.com/");
    })
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["issuer"]);
    // An unknown provider.
    let body = edit_body(&a.get(PAGE).await.json());
    let r = a.put(&format!("{PAGE}/providers/nope"), &body).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

#[tokio::test]
async fn a_slash_only_issuer_change_keeps_links() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let slash = format!("{}/", idp.issuer());
    let effects = check(&mut a, |p| p["issuer"] = json!(slash)).await;
    assert_eq!(effects["issuerChanged"], false);
    assert_eq!(effects["issuerSpellingOnly"], true);
    assert_eq!(effects["linksRemoved"], 0);
    assert_eq!(effects["people"], json!([]));
    assert_eq!(effects["confirmRequired"], false);
    assert_eq!(effects["clientSecretNeeded"], false);
    // No secret, no acknowledgement, no "Confirm It Is You".
    let r = edit(&mut a, |p| p["issuer"] = json!(slash)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
}

#[tokio::test]
async fn an_issuer_change_needs_the_secret_the_acknowledgement_and_proof() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let issuer = format!("{}2", idp.issuer());
    let effects = check(&mut a, |p| p["issuer"] = json!(issuer)).await;
    assert_eq!(effects["issuerChanged"], true);
    assert_eq!(effects["linksRemoved"], 1);
    assert_eq!(
        effects["people"],
        json!([{ "name": "Sam Rivera", "email": SAM }])
    );
    assert_eq!(effects["clientSecretNeeded"], true);
    assert_eq!(effects["confirmRequired"], true);
    // Without the secret: a field error.
    let r = edit(&mut a, |p| p["issuer"] = json!(issuer)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["clientSecret"]);
    assert_eq!(r.json()["fields"][0]["code"], "resend_required");
    let change = |p: &mut Value| {
        p["issuer"] = json!(format!("{}2", idp.issuer()));
        p["clientSecret"] = json!(CLIENT_SECRET);
    };
    // Without the acknowledgement: 409, saying how many.
    let r = edit(&mut a, change).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("removes 1 single sign-on identity link."));
    // Acknowledged, without "Confirm It Is You": 403.
    let r = edit(&mut a, |p| {
        change(p);
        p["removeIdentityLinks"] = json!(true);
    })
    .await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(&mut a, |p| {
        change(p);
        p["removeIdentityLinks"] = json!(true);
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    // A client id change needs the same (but not the secret).
    let effects = check(&mut a, |p| p["clientId"] = json!("other-client")).await;
    assert_eq!(effects["clientIdChanged"], true);
    assert_eq!(effects["clientSecretNeeded"], false);
}

#[tokio::test]
async fn who_gets_in_changes_need_proof_and_report_what_they_cancel() {
    let idp = FakeIdp::start().await;
    let s = stranded(&idp).await;
    let mut a = admin_added_only(&s).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let mut b = admin(&s).await;
    let effects = check(&mut b, |p| p["emailClaim"] = json!("preferred_username")).await;
    assert_eq!(effects["emailClaimChanged"], true);
    assert_eq!(effects["relinksCancelled"], json!(["Sam Rivera"]));
    assert_eq!(effects["invitationsCancelled"], json!(["Lee Park"]));
    assert_eq!(effects["confirmRequired"], true);
    let effects = check(&mut b, |p| p["requireVerifiedEmail"] = json!(false)).await;
    assert_eq!(effects["relinksCancelled"], json!([]));
    assert_eq!(effects["invitationsCancelled"], json!([]));
    assert_eq!(effects["confirmRequired"], true);
    let effects = check(&mut b, |p| p["buttonName"] = json!("Other")).await;
    assert_eq!(effects["confirmRequired"], false);
    for change in [
        json!({ "emailClaim": "preferred_username" }),
        json!({ "requireVerifiedEmail": false }),
        json!({ "newPeople": "create_automatically" }),
        json!({ "allowAdministrators": true }),
    ] {
        let r = edit(&mut b, |p| {
            for (k, v) in change.as_object().unwrap() {
                p[k] = v.clone();
            }
        })
        .await;
        assert!(
            r.code() == "confirm_required" || r.status == StatusCode::CONFLICT,
            "{change}: {}",
            r.body
        );
    }
    // Turning "private network" on needs it too.
    let mut c = admin(&s).await;
    c.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(
        edit(&mut c, |p| p["privateNetwork"] = json!(false))
            .await
            .status,
        StatusCode::OK
    );
    let r = edit(&mut b, |p| p["privateNetwork"] = json!(true)).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(invitations(&mut b).await.len(), 1);
}

#[tokio::test]
async fn removing_a_provider_needs_proof_ends_its_sessions_and_deletes_nobody() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    for (n, (sub, email)) in [("sub-sam", SAM), ("sub-kim", "kim@example.net")]
        .into_iter()
        .enumerate()
    {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, Spec::person(sub, email)).await;
        assert_signed_in(&r, &c);
    }
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let r = remove_provider(&mut a, false).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("removes 2 single sign-on identity links."));
    let r = remove_provider(&mut a, true).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = remove_provider(&mut a, true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"], json!([]));
    assert_eq!(r.json()["enabled"], false);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM encrypted_secrets WHERE name LIKE 'sso_provider/%'"
        )
        .await,
        0
    );
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 3);
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
    // The sign-in settings stay valid: single sign-on is off, the rest as it was.
    let settings = a.get("/api/v1/admin/settings/sign-in").await.json();
    assert_eq!(settings["singleSignOn"]["enabled"], false);
    assert_eq!(settings["localAccounts"]["enabled"], true);
    assert_eq!(session(&mut a).await.status, StatusCode::OK);
    let log = audit_entries(&mut a).await;
    let removed = log
        .iter()
        .find(|e| e["action"] == "sso.provider_removed")
        .unwrap();
    assert_eq!(removed["details"]["providers"]["identityLinksRemoved"], 2);
}

#[tokio::test]
async fn the_only_way_to_sign_in_cannot_be_removed() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["localAccounts"]["enabled"] = json!(false);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = remove_provider(&mut a, true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("only way to sign in"), "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
}

#[tokio::test]
async fn removing_one_link_needs_proof_and_allows_a_re_link_later() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let kim = "kim@example.net";
    let mut sam_browser = browser(&s, 1);
    let r = sign_in(&mut sam_browser, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &sam_browser);
    let mut kim_browser = browser(&s, 2);
    let r = sign_in(&mut kim_browser, &idp, Spec::person("sub-kim", kim)).await;
    assert_signed_in(&r, &kim_browser);
    let mut a = admin(&s).await;
    let r = remove_link(&mut a, &s, SAM).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    a.confirm_password(ADMIN_PASSWORD).await;
    s.clock.advance(60);
    let r = remove_link(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(sam["status"], "not_linked", "{sam}");
    assert_eq!(sam["unlinkedAt"], NOW + 60);
    assert_eq!(sam["lastSignInAt"], NOW);
    let (_, kim_row) = row(&mut a, kim).await;
    assert_eq!(kim_row["status"], "linked");
    // Sam's sessions through the provider ended; Kim's did not.
    assert_eq!(
        session(&mut sam_browser).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(session(&mut kim_browser).await.status, StatusCode::OK);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 3);
    // Again: not linked.
    let r = remove_link(&mut a, &s, SAM).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let log = audit_entries(&mut a).await;
    let removed: Vec<&Value> = log
        .iter()
        .filter(|e| e["action"] == "sso.link_removed")
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0]["details"]["target"], SAM);
    assert_eq!(removed[0]["details"]["sessionsEnded"], 1);
    // Sam can be allowed to re-link, and the page then shows "Re-Linked" for 7
    // days.
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam-2", SAM)).await;
    assert_signed_in(&r, &c);
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(
        (&sam["relinked"], &sam["relinkedRecently"]),
        (&json!(true), &json!(true))
    );
    s.clock.advance(7 * 86_400);
    let mut a = admin(&s).await;
    let (_, sam) = row(&mut a, SAM).await;
    assert_eq!(
        (&sam["relinked"], &sam["relinkedRecently"]),
        (&json!(true), &json!(false))
    );
}

#[tokio::test]
async fn remove_link_names_the_provider_and_person_exactly() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    // A second provider, where Kim is linked.
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "generic", "buttonName": "Other SSO",
                      "issuer": format!("{}/other", idp.issuer()), "clientId": "other",
                      "clientSecret": CLIENT_SECRET, "privateNetwork": true }));
    // Adding a provider needs "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    sql(
        &s,
        "INSERT INTO users (public_id, email, name, role, created_at, updated_at, origin)
         VALUES ('pub-kim', 'kim@example.net', 'Kim', 'user', 1, 1, 'single_sign_on');
         INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         SELECT u.id, p.public_id, p.issuer, p.client_id, 'sub-kim', 1
           FROM users u, sso_providers p WHERE u.email = 'kim@example.net' AND p.slug = 'other-sso'",
    )
    .await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let page = a.get(PAGE).await.json();
    let first = page["providers"][0]["id"].as_str().unwrap().to_owned();
    let other = page["providers"][1]["id"].as_str().unwrap().to_owned();
    let sam = person_id(&s, SAM).await;
    let kim = person_id(&s, "kim@example.net").await;
    // Sam through the other provider, Kim through the first: not linked there.
    for (provider, person) in [(&other, &sam), (&first, &kim)] {
        let r = a
            .post(
                &format!("{PAGE}/providers/{provider}/people/{person}/remove-link"),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    }
    for url in [
        format!("{PAGE}/providers/nope/people/{sam}/remove-link"),
        format!("{PAGE}/providers/{first}/people/nope/remove-link"),
    ] {
        assert_eq!(a.post(&url, &json!({})).await.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 2);
    // Removing Sam's link leaves Kim's at the other provider.
    let r = a
        .post(
            &format!("{PAGE}/providers/{first}/people/{sam}/remove-link"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM sso_identities i JOIN users u ON u.id = i.user_id
              WHERE u.email = 'kim@example.net'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn an_added_person_signs_in_once_and_is_created_then() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    // Not for a provider that creates accounts automatically.
    let r = add_person(&mut a, "Lee Park", LEE).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let r = edit(&mut a, |p| {
        p["newPeople"] = json!("administrator_added_only");
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Before anyone is added: refused.
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await, ["not_added"]);
    // Adding needs a fresh "Confirm It Is You".
    let mut b = admin(&s).await;
    let r = add_person(&mut b, "Lee Park", LEE).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    let r = add_person(&mut a, "Lee Park", " Lee@Example.NET ").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let added = invitations(&mut a).await;
    assert_eq!(added.len(), 1);
    let i = &added[0];
    let mut keys: Vec<&str> = i.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["createdAt", "createdBy", "email", "expiresAt", "id", "name"]
    );
    assert_eq!(i["email"], LEE);
    assert_eq!(i["name"], "Lee Park");
    assert_eq!(i["createdBy"], ADMIN_EMAIL);
    assert_eq!(i["expiresAt"], NOW + 7 * 86_400);
    // Nobody is created yet.
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
    // Lee signs in: created (a user, with the name given), linked, signed in.
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_signed_in(&r, &c);
    let me = session(&mut c).await.json();
    assert_eq!(me["user"]["email"], LEE);
    assert_eq!(me["user"]["role"], "user");
    assert_eq!(me["user"]["name"], "Lee Park");
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
    let (_, lee) = row(&mut a, LEE).await;
    assert_eq!(lee["status"], "linked", "{lee}");
    let log = audit_entries(&mut a).await;
    let added = log
        .iter()
        .find(|e| e["action"] == "sso.person_added")
        .unwrap();
    assert_eq!(added["actor"], ADMIN_EMAIL);
    assert_eq!(added["details"]["target"], LEE);
    let joined = log
        .iter()
        .find(|e| e["action"] == "sso.person_joined")
        .unwrap();
    assert_eq!(joined["actor"], LEE);
    assert_eq!(joined["details"]["addedBy"], ADMIN_EMAIL);
    // It worked once: another subject with Lee's address is refused.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee-2", LEE)).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    // Lee's own subject signs in as usual.
    let mut c = browser(&s, 4);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_signed_in(&r, &c);
}

/// The provider set to "Only People An Administrator Has Added", two-step
/// verification required for everyone, and Lee added: Lee's first sign-in waits
/// for the second step to be set up.
async fn added_with_second_step(s: &TestServer) -> Client<'_> {
    let mut a = admin_added_only(s).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": "everyone", "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": true, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    a
}

/// Signs in at the provider and expects to wait for the second step.
async fn first_step(c: &mut Client<'_>, idp: &FakeIdp, spec: Spec) {
    let r = sign_in(c, idp, spec).await;
    assert_eq!(location(&r), SIGNED_IN);
    assert!(
        c.cookies.contains_key(PENDING) && !c.cookies.contains_key(SESSION),
        "{r:?}"
    );
}

/// Sets up two-step verification at the browser's pending sign-in and finishes it.
async fn set_up_and_finish(c: &mut Client<'_>) -> Res {
    let p = c.get("/api/v1/auth/two-step").await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    c.csrf = p.json()["csrfToken"].as_str().map(str::to_owned);
    assert_eq!(p.json()["stage"], "set_up");
    let r = c.post("/api/v1/auth/two-step/setup", &json!({})).await;
    if r.status != StatusCode::OK {
        return r;
    }
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let code = common::totp(&key, c.server.clock.now(), 0);
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": code }),
        )
        .await;
    if r.status != StatusCode::OK {
        return r;
    }
    c.post(
        "/api/v1/auth/two-step/finish",
        &json!({ "savedCodes": true }),
    )
    .await
}

/// Cancels the browser's pending sign-in.
async fn cancel_pending(c: &mut Client<'_>) {
    let p = c.get("/api/v1/auth/two-step").await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    c.csrf = p.json()["csrfToken"].as_str().map(str::to_owned);
    let r = c.post("/api/v1/auth/two-step/cancel", &json!({})).await;
    assert!(r.status.is_success(), "{}", r.body);
}

const PROVISIONAL: &str = "SELECT count(*) FROM users WHERE provisional";
const CLAIMED: &str = "SELECT count(*) FROM sso_invitations WHERE claimed_by IS NOT NULL";

#[tokio::test]
async fn an_added_person_waits_as_provisional_until_the_second_step_is_done() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = added_with_second_step(&s).await;
    let mut b1 = browser(&s, 1);
    first_step(&mut b1, &idp, token(&s, "sub-lee", LEE)).await;
    // A provisional person holds the invitation; nobody is shown as a person yet
    // and the invitation is still listed.
    assert_eq!(count(&s, PROVISIONAL).await, 1);
    assert_eq!(count(&s, CLAIMED).await, 1);
    assert_eq!(row(&mut a, LEE).await.1, Value::Null);
    assert_eq!(invitations(&mut a).await.len(), 1);
    // Another subject with Lee's address cannot use the held invitation.
    let mut b2 = browser(&s, 2);
    let r = sign_in(&mut b2, &idp, token(&s, "sub-lee-2", LEE)).await;
    assert_refused(&r, &b2);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    // Done: a real person now, the invitation used up and the join recorded.
    let r = set_up_and_finish(&mut b1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b1).await, LEE);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
    let (_, lee) = row(&mut a, LEE).await;
    assert_eq!(lee["status"], "linked", "{lee}");
    let log = audit_entries(&mut a).await;
    let joined: Vec<&Value> = log
        .iter()
        .filter(|e| e["action"] == "sso.person_joined")
        .collect();
    assert_eq!(joined.len(), 1, "{log:?}");
    assert_eq!(joined[0]["details"]["addedBy"], ADMIN_EMAIL);
    let signed_in = log
        .iter()
        .find(|e| e["action"] == "auth.signed_in" && e["actor"] == LEE)
        .unwrap();
    assert_eq!(signed_in["details"]["added"], true, "{signed_in}");
}

#[tokio::test]
async fn an_abandoned_sign_in_leaves_the_invitation_usable_once_it_expires() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = added_with_second_step(&s).await;
    let mut b1 = browser(&s, 1);
    first_step(&mut b1, &idp, token(&s, "sub-lee", LEE)).await;
    // b1 walks away. Once its pending sign-in has expired the provisional person
    // goes and the invitation is free again.
    s.clock
        .advance(wemailit_server::two_step::PENDING_SET_UP_SECONDS + 1);
    assert_eq!(invitations(&mut a).await.len(), 1);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, CLAIMED).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    // Lee tries again and gets in.
    let mut b2 = browser(&s, 2);
    first_step(&mut b2, &idp, token(&s, "sub-lee", LEE)).await;
    let r = set_up_and_finish(&mut b2).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b2).await, LEE);
    // The old pending sign-in cannot come back to life.
    assert_eq!(
        b1.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_wrong_subject_abandoning_does_not_block_the_right_one() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = added_with_second_step(&s).await;
    // Someone else's account at the provider, with Lee's verified address.
    let mut m = browser(&s, 1);
    first_step(&mut m, &idp, token(&s, "sub-mallory", LEE)).await;
    // While that sign-in is open the invitation is held.
    let mut b = browser(&s, 2);
    let r = sign_in(&mut b, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &b);
    // It is abandoned: the provisional person is deleted at once, and the
    // invitation is free.
    cancel_pending(&mut m).await;
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, CLAIMED).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(invitations(&mut a).await.len(), 1);
    let mut b = browser(&s, 3);
    first_step(&mut b, &idp, token(&s, "sub-lee", LEE)).await;
    let r = set_up_and_finish(&mut b).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b).await, LEE);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM sso_identities WHERE subject = 'sub-lee'"
        )
        .await,
        1
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
}

#[tokio::test]
async fn two_pending_sign_ins_for_one_invitation_make_one_person() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let _a = added_with_second_step(&s).await;
    // Lee starts in two browsers: the second is the same subject, so the same
    // provisional person.
    let mut b1 = browser(&s, 1);
    first_step(&mut b1, &idp, token(&s, "sub-lee", LEE)).await;
    let mut b2 = browser(&s, 2);
    first_step(&mut b2, &idp, token(&s, "sub-lee", LEE)).await;
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(count(&s, PROVISIONAL).await, 1);
    // Cancelling one keeps the person while the other is still open.
    cancel_pending(&mut b2).await;
    assert_eq!(count(&s, PROVISIONAL).await, 1);
    assert_eq!(count(&s, CLAIMED).await, 1);
    let r = set_up_and_finish(&mut b1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b1).await, LEE);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
}

/// The administrator signed in with a two-step code (the policy asks everyone)
/// and confirmed it is them with another.
async fn admin_with_code(s: &TestServer) -> Client<'_> {
    let secret = give_two_step(s, ADMIN_EMAIL).await;
    let mut a = s.client();
    a.ip = SocketAddr::from(([203, 0, 113, 200], 40000));
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert!(r.status.is_success(), "{}", r.body);
    let r = enter_code(&mut a, &secret, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let step = wemailit_server::two_step::step_at(s.clock.now()) + 1;
    let code = wemailit_server::two_step::code_at(&secret, step);
    let r = a
        .post("/api/v1/account/confirm", &json!({ "code": code }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a
}

/// The reason of the last refused single sign-on, read from the audit log.
async fn last_refusal(s: &TestServer) -> String {
    s.state
        .db()
        .call(|c| {
            Ok(c.query_row(
                "SELECT details::jsonb ->> 'reason' FROM audit_log
                  WHERE action = 'auth.sso_refused' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
}

/// A sign-in that claims the invitation a minute before it expires.
async fn claim_just_before_expiry<'a>(
    s: &'a TestServer,
    idp: &FakeIdp,
) -> (Client<'a>, Client<'a>) {
    added_with_second_step(s).await;
    s.clock
        .advance(wemailit_server::store::SSO_INVITATION_SECONDS - 60);
    let mut b = browser(s, 1);
    first_step(&mut b, idp, token(s, "sub-lee", LEE)).await;
    assert_eq!(count(s, CLAIMED).await, 1);
    // A fresh administrator session (the first one has expired by now).
    let a = admin_with_code(s).await;
    (a, b)
}

#[tokio::test]
async fn a_claim_made_before_expiry_can_still_finish_within_the_set_up_window() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (_a, mut b) = claim_just_before_expiry(&s, &idp).await;
    s.clock.advance(10 * 60);
    let r = set_up_and_finish(&mut b).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(signed_in_as(&mut b).await, LEE);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
}

/// Signing in again and again (each sign-in a fresh pending sign-in) does not
/// keep a claimed invitation alive past its expiry plus the set-up window.
#[tokio::test]
async fn a_claimed_invitation_does_not_outlive_its_expiry_and_set_up_window() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (_a, _b) = claim_just_before_expiry(&s, &idp).await;
    let set_up = wemailit_server::two_step::PENDING_SET_UP_SECONDS;
    // Within the window, a second browser continues the joining.
    s.clock.advance(set_up - 60);
    let mut b2 = browser(&s, 2);
    first_step(&mut b2, &idp, token(&s, "sub-lee", LEE)).await;
    s.clock.advance(set_up - 60);
    let mut b3 = browser(&s, 3);
    first_step(&mut b3, &idp, token(&s, "sub-lee", LEE)).await;
    assert_eq!(count(&s, PROVISIONAL).await, 1);
    // Past the invitation's expiry plus the window: refused, the provisional
    // person goes, and the sign-in still open cannot finish.
    s.clock.advance(set_up - 60);
    let mut b4 = browser(&s, 4);
    let r = sign_in(&mut b4, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &b4);
    assert_eq!(last_refusal(&s).await, "not_added");
    assert_ne!(set_up_and_finish(&mut b3).await.status, StatusCode::OK);
    assert_eq!(session(&mut b3).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, CLAIMED).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

/// The open sign-in alone (no new sign-in) cannot finish past the bound either.
#[tokio::test]
async fn an_open_sign_in_cannot_finish_after_the_claim_has_ended() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (_a, _b) = claim_just_before_expiry(&s, &idp).await;
    let set_up = wemailit_server::two_step::PENDING_SET_UP_SECONDS;
    // Pending sign-ins chained within the window; the last lives past the bound.
    s.clock.advance(set_up - 60);
    let mut b1 = browser(&s, 2);
    first_step(&mut b1, &idp, token(&s, "sub-lee", LEE)).await;
    s.clock.advance(set_up - 60);
    let mut b2 = browser(&s, 3);
    first_step(&mut b2, &idp, token(&s, "sub-lee", LEE)).await;
    s.clock.advance(5 * 60);
    let r = set_up_and_finish(&mut b2).await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(session(&mut b2).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
}

/// A claimed invitation is listed, and can be cancelled, after its own expiry.
#[tokio::test]
async fn a_claimed_invitation_is_listed_and_cancellable_after_its_expiry() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (mut a, mut b) = claim_just_before_expiry(&s, &idp).await;
    s.clock.advance(120);
    let listed = invitations(&mut a).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    let invitation = listed[0]["id"].as_str().unwrap().to_owned();
    let provider = provider_id(&mut a).await;
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/invitations/{invitation}/cancel"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM pending_sign_ins").await, 0);
    assert_eq!(
        b.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
    // An unclaimed expired invitation is still neither listed nor cancellable.
    assert_eq!(
        add_person(&mut a, "Kim", "kim@example.net").await.status,
        StatusCode::OK
    );
    let kim = invitations(&mut a).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    s.clock
        .advance(wemailit_server::store::SSO_INVITATION_SECONDS + 1);
    let mut a = admin_with_code(&s).await;
    assert_eq!(invitations(&mut a).await, Vec::<Value>::new());
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/invitations/{kim}/cancel"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

#[tokio::test]
async fn a_provisional_person_cannot_be_signed_in_to_another_way() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = added_with_second_step(&s).await;
    let mut b1 = browser(&s, 1);
    first_step(&mut b1, &idp, token(&s, "sub-lee", LEE)).await;
    // No password sign-in (there is no password, and the answer is the usual one).
    let mut c = browser(&s, 2);
    let r = c.login(LEE, "Any-Password-123").await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials"),
        "{}",
        r.body
    );
    // No other subject, even after an administrator allows re-links: the
    // provisional person is not on the page, so cannot be allowed.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee-2", LEE)).await;
    assert_refused(&r, &c);
    let id = person_id(&s, LEE).await;
    let provider = provider_id(&mut a).await;
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/people/{id}/allow-relink"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // The administrator cancels the invitation: the provisional person goes, and
    // the open sign-in cannot finish.
    let invitation = invitations(&mut a).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/invitations/{invitation}/cancel"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, PROVISIONAL).await, 0);
    assert_eq!(
        b1.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(session(&mut b1).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

#[tokio::test]
async fn an_invitation_needs_the_verified_email_claim_exactly() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    // The configured claim is not `email`: the invitation still reads `email`.
    let r = edit(&mut a, |p| {
        p["newPeople"] = json!("administrator_added_only");
        p["emailClaim"] = json!("preferred_username");
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let refused = [
        // Another address.
        token(&s, "sub-x", "mallory@example.org"),
        // Lee's address only in the configured claim.
        with_claims(
            token(&s, "sub-x", "mallory@example.org"),
            json!({ "preferred_username": LEE }),
        ),
        // Not verified.
        {
            let mut t = token(&s, "sub-x", LEE);
            t.email_verified = false;
            t
        },
        // "Verified" as a string, not exactly `true`.
        {
            let mut t = token(&s, "sub-x", LEE);
            t.verified_claim = Some(json!("true"));
            t
        },
        // Non-ASCII look-alike (the Kelvin sign).
        token(&s, "sub-x", "\u{212A}ee@example.net"),
    ];
    for (n, spec) in refused.into_iter().enumerate() {
        let mut c = browser(&s, 10 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, spec.clone()).await;
        assert_refused(&r, &c);
        assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1, "{spec:?}");
    }
    assert_eq!(invitations(&mut a).await.len(), 1);
    // Lee's verified `email`, whatever the configured claim holds: created.
    let mut c = browser(&s, 2);
    let spec = with_claims(
        token(&s, "sub-lee", LEE),
        json!({ "preferred_username": "someone@example.org" }),
    );
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, LEE);
}

#[tokio::test]
async fn an_invitation_takes_an_unverified_address_when_the_provider_need_not_verify() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(&mut a, |p| {
        p["newPeople"] = json!("administrator_added_only");
        p["requireVerifiedEmail"] = json!(false);
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    // Still only the added address, exactly.
    for (n, email, ok) in [
        (1, "mallory@example.org", false),
        (2, "\u{212A}ee@example.net", false),
        (3, LEE, true),
    ] {
        let mut t = token(&s, "sub-lee", email);
        t.email_verified = false;
        let mut c = browser(&s, n);
        let r = sign_in(&mut c, &idp, t).await;
        if ok {
            assert_signed_in(&r, &c);
            assert_eq!(signed_in_as(&mut c).await, LEE);
        } else {
            assert_refused(&r, &c);
        }
    }
}

#[tokio::test]
async fn an_expired_invitation_is_refused_and_swept() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    s.clock.advance(7 * 86_400);
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &c);
    let mut a = admin(&s).await;
    assert_eq!(invitations(&mut a).await, Vec::<Value>::new());
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
    // The address can be added again.
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn adding_refuses_bad_and_taken_addresses() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    for (name, email, field, code) in [
        ("", LEE, "name", "required"),
        ("Lee", "", "email", "required"),
        ("Lee", "l\u{eb}e@example.net", "email", "not_ascii"),
        ("Lee", "lee@", "email", "invalid"),
        ("Dana", ADMIN_EMAIL, "email", "taken"),
        ("Dana", &ADMIN_EMAIL.to_uppercase(), "email", "taken"),
    ] {
        let r = add_person(&mut a, name, email).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{email}: {}",
            r.body
        );
        assert_eq!(r.field_errors(), [field], "{email}");
        assert_eq!(r.json()["fields"][0]["code"], code, "{email}");
    }
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let r = add_person(&mut a, "Lee Again", LEE).await;
    assert_eq!(r.json()["fields"][0]["code"], "already_added", "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

#[tokio::test]
async fn invitations_are_cancelled_by_provider_changes_and_removal() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    let invited = "SELECT count(*) FROM sso_invitations";
    let changes: [fn(&mut Value); 3] = [
        |p| p["emailClaim"] = json!("preferred_username"),
        |p| {
            p["issuer"] = json!("https://sso.example.com/other");
            p["clientSecret"] = json!(CLIENT_SECRET);
        },
        |p| p["clientId"] = json!("another-client"),
    ];
    for change in changes {
        assert_eq!(
            add_person(&mut a, "Lee Park", LEE).await.status,
            StatusCode::OK
        );
        assert_eq!(count(&s, invited).await, 1);
        let r = edit(&mut a, change).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(count(&s, invited).await, 0);
    }
    // Who gets in changes: cancelled, and adding is no longer offered.
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let r = edit(&mut a, |p| p["newPeople"] = json!("create_automatically")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, invited).await, 0);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::CONFLICT
    );
    // Removing the provider.
    let r = edit(&mut a, |p| {
        p["newPeople"] = json!("administrator_added_only");
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let r = remove_provider(&mut a, false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, invited).await, 0);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

#[tokio::test]
async fn cancelling_needs_no_proof_and_is_recorded() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let id = invitations(&mut a).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let provider = provider_id(&mut a).await;
    let mut b = admin(&s).await;
    let url = format!("{PAGE}/providers/{provider}/invitations/{id}/cancel");
    assert_eq!(
        b.post(
            &format!("{PAGE}/providers/nope/invitations/{id}/cancel"),
            &json!({})
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let r = b.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["invitations"], json!([]));
    let r = b.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let log = audit_entries(&mut b).await;
    let cancelled = log
        .iter()
        .find(|e| e["action"] == "sso.person_add_cancelled")
        .unwrap();
    assert_eq!(cancelled["details"]["target"], LEE);
    // Lee can no longer sign in.
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &c);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);
}

#[tokio::test]
async fn parallel_callbacks_create_one_added_person() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let mut urls = Vec::new();
    let mut browsers = [browser(&s, 2), browser(&s, 3)];
    for (i, c) in browsers.iter_mut().enumerate() {
        let r = c.get(&format!("/auth/oidc/{SLUG}/start")).await;
        let to = location(&r);
        let code = idp.authorize(&to);
        idp.set_for(&code, token(&s, &format!("sub-race-{i}"), LEE));
        urls.push(format!(
            "/auth/oidc/{SLUG}/callback?code={code}&state={}",
            query(&to, "state")
        ));
    }
    let (first, second) = browsers.split_at_mut(1);
    let (r1, r2) = tokio::join!(first[0].get(&urls[0]), second[0].get(&urls[1]));
    let ok = [&r1, &r2]
        .iter()
        .filter(|r| location(r) == SIGNED_IN)
        .count();
    assert_eq!(ok, 1, "{r1:?} {r2:?}");
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
}

#[tokio::test]
async fn the_people_limit_applies_to_added_people() {
    let idp = FakeIdp::start().await;
    let s = TestServer::builder()
        .public_origin(PUBLIC_URL)
        .sso_max_people(1)
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(std::slice::from_ref(&idp.cert)).unwrap(),
            ..MailOptions::default()
        })
        .build();
    let mut setup = s.client();
    setup.start_setup(&s.code()).await;
    let r = setup
        .post("/api/v1/setup/complete", &setup_body(&idp))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin_added_only(&s).await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &c);
    assert_eq!(
        refusals(&s).await.first().map(String::as_str),
        Some("people_limit")
    );
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    // Nothing was used up.
    assert_eq!(invitations(&mut a).await.len(), 1);
}

#[tokio::test]
async fn the_recovery_sign_in_cannot_add_people() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    drop(admin_added_only(&s).await);
    let mut rec = browser(&s, 9);
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    rec.confirm_password(ADMIN_PASSWORD).await;
    let r = add_person(&mut rec, "Lee Park", LEE).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 0);
}

#[tokio::test]
async fn the_new_routes_are_for_administrators_only_and_leak_nothing() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin_added_only(&s).await;
    let mut c = browser(&s, 1);
    // Sam: created before the change, a user.
    sql(
        &s,
        "UPDATE sso_providers SET new_people = 'create_automatically'",
    )
    .await;
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    sql(
        &s,
        "UPDATE sso_providers SET new_people = 'administrator_added_only'",
    )
    .await;
    assert_eq!(
        add_person(&mut a, "Lee Park", LEE).await.status,
        StatusCode::OK
    );
    session(&mut c).await;
    let provider = provider_id(&mut a).await;
    let sam = person_id(&s, SAM).await;
    let body = edit_body(&a.get(PAGE).await.json());
    for (method, url) in [
        (Method::PUT, format!("{PAGE}/providers/{provider}")),
        (Method::POST, format!("{PAGE}/providers/{provider}/check")),
        (Method::POST, format!("{PAGE}/providers/{provider}/remove")),
        (
            Method::POST,
            format!("{PAGE}/providers/{provider}/people/{sam}/remove-link"),
        ),
        (
            Method::POST,
            format!("{PAGE}/providers/{provider}/invitations"),
        ),
        (
            Method::POST,
            format!("{PAGE}/providers/{provider}/invitations/x/cancel"),
        ),
    ] {
        let r = if method == Method::PUT {
            c.put(&url, &body).await
        } else {
            c.post(&url, &body).await
        };
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{url}: {}", r.body);
    }
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_invitations").await, 1);
    let page = a.get(PAGE).await;
    for hidden in [CLIENT_SECRET, "sub-sam", "subject"] {
        assert!(!page.body.contains(hidden), "{hidden} in {}", page.body);
    }
    let effects = edit_at(&mut a, true, |_| {}).await;
    assert!(!effects.body.contains(CLIENT_SECRET) && !effects.body.contains("sub-sam"));
}

// ---------------------------------------------------------------------------
// One "Confirm It Is You" decision for every route that saves sign-in settings
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    ButtonName,
    Issuer,
    ClientId,
    PrivateNetworkOn,
    Removed,
    Added,
}

/// Makes `change` with `PUT /admin/settings/sign-in`; returns the status.
async fn change_by_settings(a: &mut Client<'_>, idp: &FakeIdp, change: Change) -> StatusCode {
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    let p = &mut body["singleSignOn"]["providers"][0];
    match change {
        Change::ButtonName => p["buttonName"] = json!("Company Login"),
        Change::Issuer => {
            p["issuer"] = json!(format!("{}2", idp.issuer()));
            p["clientSecret"] = json!(CLIENT_SECRET);
        }
        Change::ClientId => p["clientId"] = json!("another-client"),
        Change::PrivateNetworkOn => p["privateNetwork"] = json!(true),
        Change::Removed => body["singleSignOn"] = json!({ "enabled": false, "providers": [] }),
        Change::Added => body["singleSignOn"]["providers"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "type": "generic", "buttonName": "Other SSO",
                          "issuer": format!("{}/other", idp.issuer()), "clientId": "other",
                          "clientSecret": CLIENT_SECRET, "privateNetwork": true })),
    }
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert!(
        r.status == StatusCode::OK || r.code() == "confirm_required",
        "{change:?}: {}",
        r.body
    );
    r.status
}

/// Makes `change` on the Single Sign-On page (Change Provider or Remove
/// Provider); returns the status and what the dry run said beforehand. The page
/// cannot add a provider: `None`.
async fn change_by_page(
    a: &mut Client<'_>,
    idp: &FakeIdp,
    change: Change,
) -> Option<(StatusCode, bool)> {
    let edit_fn = move |p: &mut Value| match change {
        Change::ButtonName => p["buttonName"] = json!("Company Login"),
        Change::Issuer => {
            p["issuer"] = json!(format!("{}2", idp.issuer()));
            p["clientSecret"] = json!(CLIENT_SECRET);
        }
        Change::ClientId => p["clientId"] = json!("another-client"),
        Change::PrivateNetworkOn => p["privateNetwork"] = json!(true),
        Change::Removed | Change::Added => unreachable!(),
    };
    match change {
        Change::Added => None,
        Change::Removed => {
            let r = remove_provider(a, true).await;
            assert!(
                r.status == StatusCode::OK || r.code() == "confirm_required",
                "{}",
                r.body
            );
            // Removing always needs it; the page has no dry run for it.
            Some((r.status, true))
        }
        _ => {
            let dry = check(a, edit_fn).await["confirmRequired"]
                .as_bool()
                .unwrap();
            let r = edit(a, edit_fn).await;
            assert!(
                r.status == StatusCode::OK || r.code() == "confirm_required",
                "{change:?}: {}",
                r.body
            );
            Some((r.status, dry))
        }
    }
}

/// A server with the provider's private network setting off (turning it off
/// needs no proof), so turning it on can be tried.
async fn with_private_network_off(idp: &FakeIdp) -> TestServer {
    let s = server(idp).await;
    let mut a = admin(&s).await;
    let r = edit(&mut a, |p| p["privateNetwork"] = json!(false)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s
}

#[tokio::test]
async fn both_routes_make_the_same_proof_decision() {
    let idp = FakeIdp::start().await;
    for change in [
        Change::ButtonName,
        Change::Issuer,
        Change::ClientId,
        Change::PrivateNetworkOn,
        Change::Removed,
        Change::Added,
    ] {
        let needs_proof = change != Change::ButtonName;
        let expected = if needs_proof {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::OK
        };
        // The settings route, without a fresh proof, then with one.
        let s = with_private_network_off(&idp).await;
        let mut a = admin(&s).await;
        let by_settings = change_by_settings(&mut a, &idp, change).await;
        assert_eq!(by_settings, expected, "settings route: {change:?}");
        if needs_proof {
            a.confirm_password(ADMIN_PASSWORD).await;
            assert_eq!(
                change_by_settings(&mut a, &idp, change).await,
                StatusCode::OK,
                "settings route with proof: {change:?}"
            );
        }
        // The Single Sign-On page, on a server in the same state.
        let s = with_private_network_off(&idp).await;
        let mut a = admin(&s).await;
        if let Some((by_page, dry_run)) = change_by_page(&mut a, &idp, change).await {
            assert_eq!(by_page, by_settings, "the routes disagree: {change:?}");
            assert_eq!(dry_run, needs_proof, "dry run: {change:?}");
            if needs_proof {
                a.confirm_password(ADMIN_PASSWORD).await;
                assert_eq!(
                    change_by_page(&mut a, &idp, change).await.map(|r| r.0),
                    Some(StatusCode::OK),
                    "page with proof: {change:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn first_time_setup_saves_providers_without_a_proof() {
    // Setup has no session to confirm in: a provider (on a private network) is
    // added by setup itself.
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
    let mut a = admin(&s).await;
    let page = a.get(PAGE).await.json();
    assert_eq!(page["providers"][0]["privateNetwork"], true);
}

// ---------------------------------------------------------------------------
// Remove Link: never your own; a removed identity does not come back as new
// ---------------------------------------------------------------------------

/// The administrator, linked to the provider and allowed to use it: their
/// password session, and a session signed in with single sign-on in a browser of
/// their own that has confirmed it is them (with a two-step code, as a single
/// sign-on session must).
async fn administrator_by_single_sign_on<'a>(
    s: &'a TestServer,
    idp: &FakeIdp,
) -> (Client<'a>, Client<'a>) {
    link_administrator(s, idp).await;
    let mut a = admin(s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut d = browser(s, 90);
    let r = sign_in(&mut d, idp, Spec::person("sub-dana", ADMIN_EMAIL)).await;
    assert_signed_in(&r, &d);
    assert_eq!(session(&mut d).await.status, StatusCode::OK);
    let secret = give_two_step(s, ADMIN_EMAIL).await;
    let step = wemailit_server::two_step::step_at(s.clock.now()) + 1;
    let code = wemailit_server::two_step::code_at(&secret, step);
    let r = d
        .post("/api/v1/account/confirm", &json!({ "code": code }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (a, d)
}

#[tokio::test]
async fn an_administrator_cannot_remove_their_own_link() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (mut a, mut d) = administrator_by_single_sign_on(&s, &idp).await;
    let r = remove_link(&mut d, &s, ADMIN_EMAIL).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(
        r.body.contains("You cannot remove your own link"),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(session(&mut d).await.status, StatusCode::OK);
    // From a password session too: it is the person, not the session, that counts.
    let r = remove_link(&mut a, &s, ADMIN_EMAIL).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
}

/// Security recheck L-C: after another administrator removed their link, an
/// administrator (with a WeMailIt password, administrators allowed) cannot
/// give themself the permission to link it again, alone or in bulk.
#[tokio::test]
async fn an_administrator_cannot_allow_themself_to_re_link() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    // (`d`: the administrator's own session, confirmed with the code.)
    let (_a, mut a) = administrator_by_single_sign_on(&s, &idp).await;
    // As another administrator's Remove Link leaves it.
    sql(
        &s,
        "INSERT INTO sso_link_history (user_id, provider_id, unlinked_at, unlinked_by_person)
         SELECT user_id, provider_id, 5, FALSE FROM sso_identities
         ON CONFLICT (user_id, provider_id)
         DO UPDATE SET unlinked_at = 5, unlinked_by_person = FALSE;
         DELETE FROM sso_identities;",
    )
    .await;
    let r = allow(&mut a, &s, ADMIN_EMAIL).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("allow yourself"), "{}", r.body);
    let (provider, _) = row(&mut a, ADMIN_EMAIL).await;
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/allow-relink-all"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["allowed"], 0, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );
}

#[tokio::test]
async fn a_removed_link_does_not_come_back_as_a_new_person() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(remove_link(&mut a, &s, SAM).await.status, StatusCode::OK);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_removed_identities").await,
        1
    );
    // The same account at the provider, now with another address: not created
    // as a new person (which would undo the removal).
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", "sam.new@example.net")).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await.last().unwrap(), "link_removed");
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    // Other accounts are created as usual.
    let mut c = browser(&s, 3);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim", "kim@example.net")).await;
    assert_signed_in(&r, &c);
    // Allowing Sam to re-link does not by itself lift the block: while the
    // permission stands, the account under another address is still refused.
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_removed_identities").await,
        1
    );
    let mut c = browser(&s, 4);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", "sam.new@example.net")).await;
    assert_refused(&r, &c);
    assert_eq!(refusals(&s).await.last().unwrap(), "link_removed");
    // Sam re-links for real: the new link clears the block.
    let mut c = browser(&s, 5);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, SAM);
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_removed_identities").await,
        0
    );
}

/// A Remove Link, then a re-link permission that is cancelled, or left to
/// expire, without being used: the removed identity is still not made a new
/// person under "Create An Account Automatically".
#[tokio::test]
async fn an_unused_relink_permission_keeps_the_removed_identity_blocked() {
    for expire in [false, true] {
        let idp = FakeIdp::start().await;
        let s = server(&idp).await;
        let mut c = browser(&s, 1);
        let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
        assert_signed_in(&r, &c);
        let mut a = admin(&s).await;
        a.confirm_password(ADMIN_PASSWORD).await;
        assert_eq!(remove_link(&mut a, &s, SAM).await.status, StatusCode::OK);
        assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
        if expire {
            s.clock.advance(wemailit_server::store::RELINK_SECONDS + 1);
        } else {
            assert_eq!(cancel(&mut a, &s, SAM).await.status, StatusCode::OK);
        }
        assert_eq!(
            count(&s, "SELECT count(*) FROM sso_removed_identities").await,
            1,
            "expired: {expire}"
        );
        let mut c = browser(&s, 2);
        let r = sign_in(&mut c, &idp, token(&s, "sub-sam", "sam.new@example.net")).await;
        assert_refused(&r, &c);
        assert_eq!(
            refusals(&s).await.last().unwrap(),
            "link_removed",
            "expired: {expire}"
        );
        assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    }
}

#[tokio::test]
async fn adding_the_person_lets_a_removed_identity_in() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin_added_only(&s).await;
    assert_eq!(remove_link(&mut a, &s, SAM).await.status, StatusCode::OK);
    // An administrator adds the address the account now has: it signs in as
    // that new person, and the block is gone with the new link.
    assert_eq!(
        add_person(&mut a, "Sam New", "sam.new@example.net")
            .await
            .status,
        StatusCode::OK
    );
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", "sam.new@example.net")).await;
    assert_signed_in(&r, &c);
    assert_eq!(signed_in_as(&mut c).await, "sam.new@example.net");
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_removed_identities").await,
        0
    );
}

/// `PUT /admin/settings/sign-in` with a provider's `version` (from the Single
/// Sign-On page) refuses to overwrite a change someone saved since; without one
/// it saves as before.
#[tokio::test]
async fn sign_in_settings_refuse_a_stale_provider_version() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let opened = a.get(PAGE).await.json()["providers"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    // Someone renames the provider after the settings were read.
    let r = edit(&mut a, |p| p["buttonName"] = json!("Renamed Elsewhere")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"][0]["buttonName"] = json!("Company Login");
    body["singleSignOn"]["providers"][0]["version"] = json!(opened);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(
        r.body
            .contains("changed by someone else after you opened the form"),
        "{}",
        r.body
    );
    assert_eq!(
        a.get(PAGE).await.json()["providers"][0]["buttonName"],
        "Renamed Elsewhere"
    );
    // The current version saves; so does a body without one.
    let now = a.get(PAGE).await.json()["providers"][0]["version"].clone();
    body["singleSignOn"]["providers"][0]["version"] = now;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut body = sign_in_body(&a.get("/api/v1/admin/settings/sign-in").await.json());
    body["singleSignOn"]["providers"][0]["buttonName"] = json!("No Version");
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Remove Provider with the people the administrator saw would lose their link:
/// refused when someone else is linked by then (or someone has gone), so links
/// nobody agreed to are never removed.
#[tokio::test]
async fn remove_provider_refuses_when_the_linked_people_changed() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let sam = person_id(&s, SAM).await;
    // Kim links after the administrator opened the dialog that showed only Sam.
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, token(&s, "sub-kim", "kim@example.net")).await;
    assert_signed_in(&r, &c);
    let kim = person_id(&s, "kim@example.net").await;
    let provider = provider_id(&mut a).await;
    let url = format!("{PAGE}/providers/{provider}/remove");
    for expected in [json!([sam]), json!([sam, kim, "someone-else"]), json!([])] {
        let r = a
            .post(
                &url,
                &json!({ "removeIdentityLinks": true, "expectedLinkedPeople": expected }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{expected}: {}", r.body);
        assert_eq!(
            r.json()["fields"][0]["code"],
            "links_at_risk",
            "{expected}: {}",
            r.body
        );
        assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 2);
        assert_eq!(count(&s, "SELECT count(*) FROM sso_providers").await, 1);
    }
    // Exactly the people linked now, in any order: removed.
    let r = a
        .post(
            &url,
            &json!({ "removeIdentityLinks": true, "expectedLinkedPeople": [kim, sam] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
}

#[tokio::test]
async fn removing_the_provider_you_signed_in_with_signs_you_out() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let (mut a, mut d) = administrator_by_single_sign_on(&s, &idp).await;
    let page = d.get(PAGE).await.json();
    assert_eq!(page["providers"][0]["yourSession"], true);
    assert_eq!(
        a.get(PAGE).await.json()["providers"][0]["yourSession"],
        false
    );
    let r = remove_provider(&mut d, true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The administrator's own session came from it: ended too.
    assert_eq!(session(&mut d).await.status, StatusCode::UNAUTHORIZED);
    // Their password session is not from it: kept.
    assert_eq!(session(&mut a).await.status, StatusCode::OK);
}

#[tokio::test]
async fn change_provider_refuses_a_stale_form() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let page = a.get(PAGE).await.json();
    let opened = page["providers"][0]["version"].as_str().unwrap().to_owned();
    // Someone else renames the provider after the form was opened.
    let r = edit(&mut a, |p| p["buttonName"] = json!("Renamed Elsewhere")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let now = r.json()["providers"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(now, opened);
    // The stale form is refused and nothing is saved.
    let r = edit(&mut a, |p| {
        p["buttonName"] = json!("Company Login");
        p["version"] = json!(opened);
    })
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(
        r.body
            .contains("changed by someone else after you opened the form"),
        "{}",
        r.body
    );
    assert_eq!(
        a.get(PAGE).await.json()["providers"][0]["buttonName"],
        "Renamed Elsewhere"
    );
    // The current version saves.
    let r = edit(&mut a, |p| {
        p["buttonName"] = json!("Company Login");
        p["version"] = json!(now);
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // "Allow Administrators" is part of what the form showed.
    let stale = r.json()["providers"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = edit(&mut a, |p| {
        p["allowAdministrators"] = json!(false);
        p["version"] = json!(stale);
    })
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

#[tokio::test]
async fn the_link_conflict_is_marked_for_clients() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    let mut a = admin(&s).await;
    let r = remove_provider(&mut a, false).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "removeIdentityLinks");
    assert_eq!(r.json()["fields"][0]["code"], "links_at_risk");
}

// ---------------------------------------------------------------------------
// The person's own link (Settings → Sign-In Methods; people-and-devices.html
// view 2, decisions 20 to 23)
// ---------------------------------------------------------------------------

// The self-link tests use `LEE` (above), added with a WeMailIt password.
const METHODS: &str = "/api/v1/account/sign-in-methods";

/// Lee, added with a password and signed in with it in browser `n`.
async fn lee(s: &TestServer, n: u8) -> Client<'_> {
    s.add_user(LEE, common::USER_PASSWORD).await;
    let mut c = browser(s, n);
    let r = c.login(LEE, common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

async fn own_provider(c: &mut Client<'_>) -> String {
    let r = c.get(METHODS).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["providers"][0]["id"].as_str().unwrap().to_owned()
}

/// `POST /account/sso/{pid}/link` with Confirm It Is You for adding a way in:
/// the WeMailIt `password` (two-step verification is off in these tests).
async fn link_request(c: &mut Client<'_>, pid: &str, password: &str) -> Res {
    c.post(
        &format!("/api/v1/account/sso/{pid}/link"),
        &json!({ "password": password }),
    )
    .await
}

/// Starts a self-link of a person with `common::USER_PASSWORD`; returns the
/// provider URL.
async fn start_link(c: &mut Client<'_>) -> String {
    start_link_with(c, common::USER_PASSWORD).await
}

/// Starts a self-link with the WeMailIt `password`; returns the provider URL.
async fn start_link_with(c: &mut Client<'_>, password: &str) -> String {
    let pid = own_provider(c).await;
    let r = link_request(c, &pid, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(c.cookies.contains_key(FLOW));
    r.json()["url"].as_str().unwrap().to_owned()
}

/// The provider's answer to a self-link started at `to`, in browser `c`.
async fn finish_link(c: &mut Client<'_>, idp: &FakeIdp, to: &str, spec: Spec) -> Res {
    let code = idp.authorize(to);
    idp.set_next(spec);
    c.get(&format!(
        "/auth/oidc/{SLUG}/callback?code={code}&state={}",
        query(to, "state")
    ))
    .await
}

fn link_failed(r: &Res, why: &str) {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        location(r),
        format!("/settings/sign-in-methods?sso=link_failed&why={why}")
    );
}

async fn self_audit(s: &TestServer) -> Vec<(String, Value)> {
    let mut a = admin(s).await;
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["action"]
                .as_str()
                .is_some_and(|a| a.starts_with("sso.self_"))
        })
        .map(|e| {
            (
                e["action"].as_str().unwrap().to_owned(),
                e["details"].clone(),
            )
        })
        // Oldest first.
        .rev()
        .collect()
}

async fn unlink(c: &mut Client<'_>, pid: &str) -> Res {
    c.send(
        Method::POST,
        &format!("/api/v1/account/sso/{pid}/unlink"),
        None,
        &[],
    )
    .await
}

#[tokio::test]
async fn a_person_links_their_own_identity_and_unlinks_it() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = lee(&s, 1).await;
    let r = c.get(METHODS).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let page = r.json();
    assert_eq!(page["canLink"], true);
    assert_eq!(page["hasPassword"], true);
    assert_eq!(page["providers"][0]["linked"], false);
    let pid = own_provider(&mut c).await;

    // Confirm It Is You in the request (code review M5): the password is
    // needed, and must be right. An earlier confirmation is not enough.
    c.confirm_password(common::USER_PASSWORD).await;
    let r = c
        .post(&format!("/api/v1/account/sso/{pid}/link"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "password");
    assert_eq!(r.json()["fields"][0]["code"], "required");
    let r = link_request(&mut c, &pid, "not-the-password").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "incorrect");
    assert!(!c.cookies.contains_key(FLOW));
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", "Lee@Example.net")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    assert!(!c.cookies.contains_key(FLOW));
    // Still the same password session.
    assert_eq!(session(&mut c).await.json()["user"]["email"], LEE);
    assert_eq!(c.get(METHODS).await.json()["providers"][0]["linked"], true);

    // Sign In With the provider now opens Lee's account.
    let mut d = browser(&s, 2);
    let r = sign_in(&mut d, &idp, token(&s, "sub-lee", LEE)).await;
    assert_signed_in(&r, &d);
    assert_eq!(session(&mut d).await.json()["user"]["email"], LEE);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 2);
    // A single sign-on session cannot start another link.
    let r = link_request(&mut d, &pid, common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    // Already linked.
    let r = link_request(&mut c, &pid, common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Unlink needs a fresh Confirm It Is You (security review L1): a new
    // password session of Lee that has not confirmed is refused.
    let mut f = browser(&s, 4);
    assert_eq!(
        f.login(LEE, common::USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let r = unlink(&mut f, &pid).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required")
    );
    assert_eq!(c.get(METHODS).await.json()["providers"][0]["linked"], true);
    // Unlink: the single sign-on session ends; the password session stays.
    c.confirm_password(common::USER_PASSWORD).await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(session(&mut d).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert_eq!(c.get(METHODS).await.json()["providers"][0]["linked"], false);
    // Recorded as the person's own removal, not an administrator's.
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM sso_link_history WHERE unlinked_by_person"
        )
        .await,
        1
    );
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // The identity does not come back as a new person.
    let mut e = browser(&s, 3);
    let r = sign_in(&mut e, &idp, token(&s, "sub-lee", LEE)).await;
    assert_refused(&r, &e);
    // Lee can link it again (both sides proved once more).
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");

    let audit = self_audit(&s).await;
    let actions: Vec<&str> = audit.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        vec!["sso.self_linked", "sso.self_unlinked", "sso.self_linked"]
    );
    assert_eq!(audit[1].1["sessionsEnded"], 1);
}

#[tokio::test]
async fn a_self_link_is_refused_without_both_proofs() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = lee(&s, 1).await;
    // Another person, created by single sign-on with their own identity.
    let mut o = browser(&s, 2);
    let r = sign_in(&mut o, &idp, token(&s, "sub-other", "other@example.net")).await;
    assert_signed_in(&r, &o);

    for (n, spec, why) in [
        // The provider's address is not Lee's.
        (0, token(&s, "sub-lee", "someone@example.com"), "mismatch"),
        // Another address, not verified either.
        (
            1,
            {
                let mut t = token(&s, "sub-lee", "someone@example.com");
                t.email_verified = false;
                t
            },
            "mismatch",
        ),
        // No address at all.
        (
            2,
            {
                let mut t = token(&s, "sub-lee", LEE);
                t.email = None;
                t
            },
            "mismatch",
        ),
        // Lee's address only in another claim.
        (
            4,
            with_claims(
                token(&s, "sub-lee", "someone@example.com"),
                json!({ "preferred_username": LEE }),
            ),
            "mismatch",
        ),
        // A letter outside ASCII (the Kelvin sign).
        (
            5,
            token(&s, "sub-lee", &LEE.replacen('l', "\u{212A}", 1)),
            "mismatch",
        ),
        // Somebody else's identity naming Lee's address: neutral.
        (3, token(&s, "sub-other", LEE), "taken"),
    ] {
        c.confirm_password(common::USER_PASSWORD).await;
        let to = start_link(&mut c).await;
        let r = finish_link(&mut c, &idp, &to, spec).await;
        link_failed(&r, why);
        assert!(
            !r.headers
                .get("location")
                .unwrap()
                .to_str()
                .unwrap()
                .contains('@'),
            "{n}"
        );
    }
    // Only the other person's own link exists; they still sign in as themselves.
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);
    assert_eq!(
        session(&mut o).await.json()["user"]["email"],
        "other@example.net"
    );

    // The flow cookie in another browser (without Lee's session): refused.
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let mut x = browser(&s, 3);
    x.cookies
        .insert(FLOW.to_owned(), c.cookies.get(FLOW).unwrap().clone());
    let r = finish_link(&mut x, &idp, &to, token(&s, "sub-lee", LEE)).await;
    link_failed(&r, "failed");
    assert!(!x.cookies.contains_key(SESSION));
    // A failure before the person is known comes back to the same page.
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = c
        .get(&format!(
            "/auth/oidc/{SLUG}/callback?code=x&state={}-wrong",
            query(&to, "state")
        ))
        .await;
    link_failed(&r, "failed");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 1);

    let reasons: Vec<String> = self_audit(&s)
        .await
        .into_iter()
        .map(|(_, d)| d["reason"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        reasons,
        vec![
            "email_mismatch",
            "email_mismatch",
            "email_missing",
            "email_mismatch",
            "email_missing",
            "identity_taken",
            // The other browser: recorded with Lee, who started it (security
            // review L7).
            "session_changed"
        ]
    );
}

/// Authentik says `email_verified: false` for everybody since 2025.10.
#[tokio::test]
async fn a_self_link_needs_no_verified_address() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = lee(&s, 1).await;
    // The provider requires verified addresses of new people; not of a self-link.
    let unverified = |s: &TestServer| {
        let mut t = token(s, "sub-lee", LEE);
        t.email_verified = false;
        t
    };
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    // The provider asks who it is, whoever is signed in there.
    assert_eq!(query(&to, "prompt"), "login");
    let r = finish_link(&mut c, &idp, &to, unverified(&s)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    let mut d = browser(&s, 2);
    let r = sign_in(&mut d, &idp, unverified(&s)).await;
    assert_signed_in(&r, &d);
    assert_eq!(signed_in_as(&mut d).await, LEE);

    // After an administrator removed the link and allowed it again, it does.
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = remove_link(&mut a, &s, LEE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(allow(&mut a, &s, LEE).await.status, StatusCode::OK);
    let mut as_text = token(&s, "sub-lee", LEE);
    as_text.verified_claim = Some(json!("true"));
    for spec in [unverified(&s), as_text] {
        c.confirm_password(common::USER_PASSWORD).await;
        let to = start_link(&mut c).await;
        let r = finish_link(&mut c, &idp, &to, spec).await;
        link_failed(&r, "unverified");
    }
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
}

#[tokio::test]
async fn administrators_link_only_while_allowed() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut a = admin(&s).await;
    let page = a.get(METHODS).await.json();
    assert_eq!(page["administrator"], true);
    assert_eq!(page["administratorsMayUseSso"], false);
    let pid = page["providers"][0]["id"].as_str().unwrap().to_owned();
    let r = link_request(&mut a, &pid, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.code(), "forbidden");

    // Allowed: the administrator links, then signs in with it. (Changing the
    // setting needs its own Confirm It Is You.)
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["allowAdministrators"] = json!(true);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let to = start_link_with(&mut a, ADMIN_PASSWORD).await;
    // Turned off while the administrator is at the provider: refused.
    body["singleSignOn"]["allowAdministrators"] = json!(false);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = finish_link(&mut a, &idp, &to, token(&s, "sub-dana", ADMIN_EMAIL)).await;
    link_failed(&r, "administrator");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
}

#[tokio::test]
async fn unlink_is_refused_while_it_is_the_only_way_in() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    session(&mut c).await;
    let page = c.get(METHODS).await.json();
    assert_eq!(page["hasPassword"], false);
    assert_eq!(page["canLink"], false);
    let pid = page["providers"][0]["id"].as_str().unwrap().to_owned();
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("only way to sign in"), "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    // Link Mailbox is not open to a single sign-on session either.
    let r = c
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": SAM, "password": "anything" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

#[tokio::test]
async fn a_single_sign_on_session_opens_mail_once_a_mailbox_is_linked() {
    use common::mailfake::{ADA, ADA_PASSWORD};
    let idp = FakeIdp::start().await;
    let imap = wemailit_core::testing::FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    let roots = [idp.cert.clone(), imap.certificate_der().to_vec()];
    let s = TestServer::builder()
        .public_origin(PUBLIC_URL)
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(&roots)
                .unwrap()
                .with_sieve_port(common::mailfake::closed_port())
                .with_dav_port(common::mailfake::closed_port()),
            ..MailOptions::default()
        })
        .build();
    let mut setup = s.client();
    setup.start_setup(&s.code()).await;
    let r = setup
        .post("/api/v1/setup/complete", &setup_body(&idp))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    common::mailfake::point_mail_server(&s, imap.port()).await;

    // Ada: a WeMailIt password, then her own single sign-on link.
    s.add_user(ADA, common::USER_PASSWORD).await;
    let mut c = browser(&s, 1);
    assert_eq!(
        c.login(ADA, common::USER_PASSWORD).await.status,
        StatusCode::OK
    );
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-ada", ADA)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");

    let mut d = browser(&s, 2);
    let r = sign_in(&mut d, &idp, token(&s, "sub-ada", ADA)).await;
    assert_signed_in(&r, &d);
    session(&mut d).await;
    // No mailbox linked yet: mail stays closed.
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Linked (in the password session): the single sign-on session opens it.
    let r = c
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": ADA, "password": ADA_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json().as_array().unwrap().len(), 1);

    // Unlinked: closed again.
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/account/mailbox/{id}/unlink"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

/// Security review M2: after an administrator's Remove Link, Lee cannot link
/// the provider again by themselves; an administrator's re-link permission
/// lets them, once (the link uses it up). After Lee's own Unlink no
/// permission is needed.
#[tokio::test]
async fn after_an_administrators_remove_link_a_self_link_needs_a_permission() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = lee(&s, 1).await;
    let pid = own_provider(&mut c).await;
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");

    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = remove_link(&mut a, &s, LEE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = link_request(&mut c, &pid, common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("removed this link"), "{}", r.body);
    assert!(!c.cookies.contains_key(FLOW));
    // The provider's page lists Lee as removed, with Allow Re-Link offered.
    let (_, listed) = row(&mut a, LEE).await;
    assert_eq!(listed["status"], "not_linked", "{listed}");
    assert!(listed["unlinkedAt"].is_i64(), "{listed}");
    assert_eq!(listed["relinkBlocked"], Value::Null, "{listed}");

    // Allowed again: Lee links it, and the permission is used up.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = allow(&mut a, &s, LEE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    assert_eq!(
        count(&s, "SELECT count(*) FROM sso_relink_allowances").await,
        0
    );

    // Lee's own Unlink: linking again needs no permission.
    c.confirm_password(common::USER_PASSWORD).await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    // ... and the page never showed Lee's own Unlink as a removal.
    c.confirm_password(common::USER_PASSWORD).await;
    assert_eq!(unlink(&mut c, &pid).await.status, StatusCode::NO_CONTENT);
    let (_, listed) = row(&mut a, LEE).await;
    assert_eq!(listed, Value::Null, "{listed}");
}

/// Security review M2: a provider set to "Only People An Administrator Has
/// Added" is not offered for self-linking, refuses a start and refuses at the
/// return a link started before the change.
#[tokio::test]
async fn a_provider_only_for_added_people_refuses_self_links() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = lee(&s, 1).await;
    let pid = own_provider(&mut c).await;
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let _a = admin_added_only(&s).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-lee", LEE)).await;
    link_failed(&r, "not_added");
    assert_eq!(count(&s, "SELECT count(*) FROM sso_identities").await, 0);
    assert_eq!(c.get(METHODS).await.json()["providers"], json!([]));
    let r = link_request(&mut c, &pid, common::USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let reasons: Vec<String> = self_audit(&s)
        .await
        .into_iter()
        .map(|(_, d)| d["reason"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(reasons, vec!["not_added"]);
}

/// Fake identity provider, fake IMAP server with Ada, and a set-up server
/// whose Mail Server is that IMAP server and whose single sign-on is on.
async fn sso_with_mail() -> (FakeIdp, wemailit_core::testing::FakeImap, TestServer) {
    let imap = wemailit_core::testing::FakeImap::start().await;
    sso_with_mail_at(imap, &[]).await
}

/// [`sso_with_mail`] with the given fake IMAP server, trusting `more`
/// certificates too.
async fn sso_with_mail_at(
    imap: wemailit_core::testing::FakeImap,
    more: &[Vec<u8>],
) -> (FakeIdp, wemailit_core::testing::FakeImap, TestServer) {
    use common::mailfake::{ADA, ADA_PASSWORD};
    let idp = FakeIdp::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    let mut roots = vec![idp.cert.clone(), imap.certificate_der().to_vec()];
    roots.extend(more.iter().cloned());
    let s = TestServer::builder()
        .public_origin(PUBLIC_URL)
        .mail(MailOptions {
            test_hooks: TestHooks::trust_roots(&roots)
                .unwrap()
                .with_sieve_port(common::mailfake::closed_port())
                .with_dav_port(common::mailfake::closed_port()),
            ..MailOptions::default()
        })
        .build();
    let mut setup = s.client();
    setup.start_setup(&s.code()).await;
    let r = setup
        .post("/api/v1/setup/complete", &setup_body(&idp))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    common::mailfake::point_mail_server(&s, imap.port()).await;
    (idp, imap, s)
}

/// Link Mailbox review H1: a single sign-on session reaches only the Mail
/// Server's accounts. Once the Mail Server moved, Ada's account is not one of
/// them: `404`, nothing hidden, the password session still sees it.
#[tokio::test]
async fn a_single_sign_on_session_cannot_unlink_an_account_outside_the_mail_server() {
    use common::mailfake::{ADA, ADA_PASSWORD};
    let (idp, _imap, s) = sso_with_mail().await;
    s.add_user(ADA, common::USER_PASSWORD).await;
    let mut c = browser(&s, 1);
    assert_eq!(
        c.login(ADA, common::USER_PASSWORD).await.status,
        StatusCode::OK
    );
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, &idp, &to, token(&s, "sub-ada", ADA)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    c.confirm_password(common::USER_PASSWORD).await;
    let r = c
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": ADA, "password": ADA_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut d = browser(&s, 2);
    let r = sign_in(&mut d, &idp, token(&s, "sub-ada", ADA)).await;
    assert_signed_in(&r, &d);
    session(&mut d).await;
    common::mailfake::point_mail_server(&s, common::mailfake::closed_port()).await;
    for path in [
        format!("/api/v1/account/mailbox/{id}/unlink"),
        "/api/v1/account/mailbox/999/unlink".to_owned(),
    ] {
        let r = d.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}: {}", r.body);
    }
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_account_links WHERE state = 'unlinked'"
        )
        .await,
        0
    );
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.json().as_array().unwrap().len(), 1, "{}", r.body);
}

/// Ada with a WeMailIt password, her own single sign-on link and her mailbox
/// linked at the Mail Server; returns her password session, a single sign-on
/// session and the mailbox's account id.
async fn ada_linked_both_ways<'a>(
    s: &'a TestServer,
    idp: &FakeIdp,
) -> (Client<'a>, Client<'a>, String) {
    use common::mailfake::{ADA, ADA_PASSWORD};
    s.add_user(ADA, common::USER_PASSWORD).await;
    let mut c = browser(s, 1);
    assert_eq!(
        c.login(ADA, common::USER_PASSWORD).await.status,
        StatusCode::OK
    );
    c.confirm_password(common::USER_PASSWORD).await;
    let to = start_link(&mut c).await;
    let r = finish_link(&mut c, idp, &to, token(s, "sub-ada", ADA)).await;
    assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked");
    let r = c
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": ADA, "password": ADA_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut d = browser(s, 2);
    let r = sign_in(&mut d, idp, token(s, "sub-ada", ADA)).await;
    assert_signed_in(&r, &d);
    session(&mut d).await;
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (c, d, id)
}

/// Code review M3 / security review L3: a link to a provider that cannot be
/// used (no client secret) is not another way in. Sam (created by single sign-on,
/// no password) cannot unlink the provider that works.
#[tokio::test]
async fn unlink_does_not_count_a_provider_that_cannot_be_used() {
    let idp = FakeIdp::start().await;
    let s = server(&idp).await;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, token(&s, "sub-sam", SAM)).await;
    assert_signed_in(&r, &c);
    session(&mut c).await;
    let pid = own_provider(&mut c).await;
    // A second provider without a client secret, and Sam's link to it.
    sql(
        &s,
        &format!(
            "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name,
                 issuer, client_id, scopes, email_claim, admin_group, new_people,
                 require_verified_email, private_network, created_at, updated_at)
             SELECT 'prov-unusable', 'unusable', position + 1, provider_type, 'Unusable',
                 issuer, client_id || '-b', scopes, email_claim, admin_group, new_people,
                 require_verified_email, private_network, created_at, updated_at
               FROM sso_providers WHERE public_id = '{pid}';
             INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
             SELECT id, 'prov-unusable', 'https://unusable.example', 'b', 'sub-sam-b', 1
               FROM users WHERE email = '{SAM}';"
        ),
    )
    .await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("only way to sign in"), "{}", r.body);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
}

/// Code review M3: Mailbox Login counts as another way in when it is on, for
/// a person who is not an administrator and has their own mailbox linked.
#[tokio::test]
async fn unlink_counts_mailbox_login_when_it_works() {
    use common::mailfake::ADA;
    let (idp, _imap, s) = sso_with_mail().await;
    let (mut c, _d, _id) = ada_linked_both_ways(&s, &idp).await;
    // Ada has no WeMailIt password any more.
    sql(
        &s,
        &format!(
            "DELETE FROM password_credentials WHERE user_id = (SELECT id FROM users WHERE email = '{ADA}')"
        ),
    )
    .await;
    let pid = own_provider(&mut c).await;
    // Mailbox Login off: the link is the only way in.
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // (The password session confirmed it is Ada when she linked.)
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // Mailbox Login on: Ada can still sign in with her mailbox.
    body["mailboxLogin"] = json!({ "enabled": true, "allowedDomains": ["example.com"] });
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

/// Security recheck L-E: with password sign-in off, Mailbox Login counts as
/// another way in only for a person it would sign in: not while another
/// provider link is left (even an unusable one), not for a person single
/// sign-on created.
#[tokio::test]
async fn unlink_counts_mailbox_login_only_for_people_it_admits() {
    use common::mailfake::ADA;
    let (idp, _imap, s) = sso_with_mail().await;
    let (mut c, _d, _id) = ada_linked_both_ways(&s, &idp).await;
    let pid = own_provider(&mut c).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    body["mailboxLogin"] = json!({ "enabled": true, "allowedDomains": ["example.com"] });
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Password sign-in off (as stored; Ada's session stays open here).
    sql(
        &s,
        "UPDATE sign_in_methods SET settings = replace(settings, '\"enabled\":true', '\"enabled\":false')
          WHERE method = 'local_accounts'",
    )
    .await;
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM sign_in_methods
              WHERE method = 'local_accounts' AND settings LIKE '%\"enabled\":false%'"
        )
        .await,
        1
    );
    // (b) A link to a provider that cannot be used: Mailbox Login would
    // refuse Ada while it is there, so it does not count.
    sql(
        &s,
        &format!(
            "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name,
                 issuer, client_id, scopes, email_claim, admin_group, new_people,
                 require_verified_email, private_network, created_at, updated_at)
             SELECT 'prov-unusable', 'unusable', position + 1, provider_type, 'Unusable',
                 issuer, client_id || '-b', scopes, email_claim, admin_group, new_people,
                 require_verified_email, private_network, created_at, updated_at
               FROM sso_providers WHERE public_id = '{pid}';
             INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
             SELECT id, 'prov-unusable', 'https://unusable.example', 'b', 'sub-ada-b', 1
               FROM users WHERE email = '{ADA}';"
        ),
    )
    .await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("only way to sign in"), "{}", r.body);
    sql(
        &s,
        "DELETE FROM sso_identities WHERE provider_id = 'prov-unusable'",
    )
    .await;
    // (a) A person single sign-on created: never signed in by Mailbox Login.
    sql(
        &s,
        &format!(
            "CREATE TABLE ada_origin AS SELECT origin FROM users WHERE email = '{ADA}';
             UPDATE users SET origin = 'single_sign_on' WHERE email = '{ADA}';"
        ),
    )
    .await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // Neither: Mailbox Login would sign Ada in, so the unlink goes through.
    sql(
        &s,
        &format!("UPDATE users SET origin = (SELECT origin FROM ada_origin) WHERE email = '{ADA}'"),
    )
    .await;
    let r = unlink(&mut c, &pid).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

/// Code review M1, scenario A: the only stored password is for an account that
/// is not at the Mail Server (here: the Mail Server moved). The single sign-on
/// session opens no mail (`403`), not an empty list.
#[tokio::test]
async fn single_sign_on_mail_needs_a_password_at_the_mail_server() {
    let (idp, _imap, s) = sso_with_mail().await;
    let (mut c, mut d, _id) = ada_linked_both_ways(&s, &idp).await;
    // A password stored for another server (as a custom Mailbox Login server
    // would have checked it): the Mail Server's change deletes Ada's, so it is
    // put back to stand for one.
    sql(
        &s,
        "CREATE TABLE kept_secrets AS SELECT * FROM mail_secrets",
    )
    .await;
    common::mailfake::point_mail_server(&s, common::mailfake::closed_port()).await;
    sql(&s, "INSERT INTO mail_secrets SELECT * FROM kept_secrets").await;
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_secrets WHERE kind = 'imap-password'"
        )
        .await,
        1
    );
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    // The password session still opens the account.
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.json().as_array().unwrap().len(), 1, "{}", r.body);
}

/// Code review M1, scenario B: the Mail Server account's password was removed
/// (as after a rejection) while a password of another account is still stored.
/// The single sign-on session opens no mail.
#[tokio::test]
async fn single_sign_on_mail_closes_when_the_mail_server_password_is_gone() {
    use common::mailfake::{ADA, ADA_PASSWORD};
    let other = wemailit_core::testing::FakeImap::start().await;
    other.add_user(ADA, ADA_PASSWORD);
    let first_imap = wemailit_core::testing::FakeImap::start().await;
    let (idp, _imap, s) = sso_with_mail_at(first_imap, &[other.certificate_der().to_vec()]).await;
    let (mut c, mut d, first) = ada_linked_both_ways(&s, &idp).await;
    // The Mail Server moves to a second server (the first account's password
    // is put back, as above); Ada links her mailbox there.
    sql(
        &s,
        "CREATE TABLE kept_secrets AS SELECT * FROM mail_secrets",
    )
    .await;
    common::mailfake::point_mail_server(&s, other.port()).await;
    sql(&s, "INSERT INTO mail_secrets SELECT * FROM kept_secrets").await;
    c.confirm_password(common::USER_PASSWORD).await;
    let r = c
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": ADA, "password": ADA_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let second = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(first, second);
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The second account's password is removed; the first's stays.
    let account: i64 = second.parse().unwrap();
    s.state
        .db()
        .call(move |c| {
            c.execute(
                "DELETE FROM mail_secrets WHERE account = ?1",
                wemailit_sql::params![account],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_secrets WHERE kind = 'imap-password'"
        )
        .await,
        1
    );
    let r = d.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

const GROUP: &str = "wemailit-admins";

/// A server whose provider has an administrators group.
async fn group_server(idp: &FakeIdp) -> TestServer {
    let mut body = setup_body(idp);
    body["signInMethods"]["singleSignOn"]["providers"][0]["adminGroup"] = json!(GROUP);
    server_with(idp, body).await
}

fn with_groups(sub: &str, email: &str, groups: &Value) -> Spec {
    let mut spec = Spec::person(sub, email);
    spec.extra = json!({ "groups": groups });
    spec
}

async fn role(c: &mut Client<'_>) -> String {
    let r = session(c).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["user"]["role"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn the_group_gives_and_takes_the_administrator_role() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let email = "sam@example.net";
    // Not in the group: no claim, another name, other capitals, another shape.
    for (n, groups) in [
        Value::Null,
        json!(["staff", "WeMailIt-Admins", "wemailit-admins2"]),
        json!({ "wemailit-admins": true }),
        json!([{ "name": GROUP }]),
    ]
    .iter()
    .enumerate()
    {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, with_groups("sub-sam", email, groups)).await;
        assert_signed_in(&r, &c);
        assert_eq!(role(&mut c).await, "user", "{groups}");
        assert_eq!(
            c.get("/api/v1/admin/people").await.status,
            StatusCode::FORBIDDEN
        );
    }
    // In it: an administrator, without "Allow Administrators"; the sessions
    // from before are gone.
    let mut old = browser(&s, 10);
    let r = sign_in(&mut old, &idp, Spec::person("sub-sam", email)).await;
    assert_signed_in(&r, &old);
    let mut c = browser(&s, 11);
    let r = sign_in(
        &mut c,
        &idp,
        with_groups("sub-sam", email, &json!(["staff", GROUP])),
    )
    .await;
    assert_signed_in(&r, &c);
    assert_eq!(role(&mut c).await, "administrator");
    assert_eq!(c.get("/api/v1/admin/people").await.status, StatusCode::OK);
    assert_eq!(session(&mut old).await.status, StatusCode::UNAUTHORIZED);
    // Again, with the claim as one name: still one, and nothing ends.
    let mut again = browser(&s, 12);
    let r = sign_in(
        &mut again,
        &idp,
        with_groups("sub-sam", email, &json!(GROUP)),
    )
    .await;
    assert_signed_in(&r, &again);
    assert_eq!(role(&mut c).await, "administrator");
    // Out of the group: a person at the next sign-in, in every session.
    let mut out = browser(&s, 13);
    let r = sign_in(
        &mut out,
        &idp,
        with_groups("sub-sam", email, &json!(["staff"])),
    )
    .await;
    assert_signed_in(&r, &out);
    assert_eq!(role(&mut out).await, "user");
    assert_eq!(role(&mut c).await, "user");
    assert_eq!(
        c.get("/api/v1/admin/people").await.status,
        StatusCode::FORBIDDEN
    );
    let mut a = admin(&s).await;
    let log = a.get("/api/v1/admin/audit-log?limit=200").await.json();
    let entries = log["entries"].as_array().unwrap();
    for action in ["sso.administrator_given", "sso.administrator_taken"] {
        let n = entries.iter().filter(|e| e["action"] == action).count();
        assert_eq!(n, 1, "{action}");
    }
}

#[tokio::test]
async fn the_group_leaves_other_administrators_and_password_holders_alone() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    link_administrator(&s, &idp).await;
    // The administrator from setup still needs "Allow Administrators", in the
    // group or not, and keeps the role.
    for (n, groups) in [json!([GROUP]), json!([])].iter().enumerate() {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(&mut c, &idp, with_groups("sub-dana", ADMIN_EMAIL, groups)).await;
        assert_refused(&r, &c);
    }
    // The same refusal twice is one entry in the log.
    assert_eq!(refusals(&s).await, vec!["administrator"]);
    assert_eq!(
        count(&s, "SELECT count(*) FROM users WHERE role = 'administrator' AND sso_admin_provider IS NULL").await,
        1
    );
    // Somebody with a WeMailIt password is never made one.
    let mut c = browser(&s, 5);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    sql(
        &s,
        "INSERT INTO password_credentials (user_id, phc, changed_at)
         SELECT id, 'x', 1 FROM users WHERE email = 'sam@example.net'",
    )
    .await;
    let mut c = browser(&s, 6);
    let r = sign_in(
        &mut c,
        &idp,
        with_groups("sub-sam", "sam@example.net", &json!([GROUP])),
    )
    .await;
    assert_signed_in(&r, &c);
    assert_eq!(role(&mut c).await, "user");
}

#[tokio::test]
async fn the_two_step_policy_for_administrators_counts_at_once() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut a = admin(&s).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": "administrators_only", "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": true, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut c = browser(&s, 1);
    let r = sign_in(
        &mut c,
        &idp,
        with_groups("sub-sam", "sam@example.net", &json!([GROUP])),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(!c.cookies.contains_key(SESSION), "{:?}", r.headers);
    assert!(c.cookies.contains_key(PENDING), "{:?}", r.headers);
}

#[tokio::test]
async fn group_administrators_cannot_reach_the_one_from_setup() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    link_administrator(&s, &idp).await;
    let mut g = browser(&s, 1);
    let r = sign_in(
        &mut g,
        &idp,
        with_groups("sub-sam", "sam@example.net", &json!([GROUP])),
    )
    .await;
    assert_signed_in(&r, &g);
    let mut other = browser(&s, 2);
    let r = sign_in(
        &mut other,
        &idp,
        with_groups("sub-lee", "lee@example.net", &json!([GROUP])),
    )
    .await;
    assert_signed_in(&r, &other);
    assert_eq!(role(&mut g).await, "administrator");
    sql(&s, "UPDATE sessions SET confirmed_until = 9999999999").await;
    let dana = person_id(&s, ADMIN_EMAIL).await;
    let lee = person_id(&s, "lee@example.net").await;
    let mut a = admin(&s).await;
    let provider = row(&mut a, ADMIN_EMAIL).await.0;
    let people = "/api/v1/admin/people";
    let block = json!({ "blockSignIn": true, "blockMailcow": false });
    for (url, body) in [
        (format!("{people}/{dana}/block"), block.clone()),
        (
            format!("/api/v1/admin/two-step/people/{dana}/reset"),
            json!({}),
        ),
        (
            format!("{people}/{dana}/password-link"),
            json!({ "stopCurrentPassword": true }),
        ),
        (
            format!("{PAGE}/providers/{provider}/people/{dana}/remove-link"),
            json!({}),
        ),
        (
            format!("{PAGE}/providers/{provider}/people/{dana}/allow-relink"),
            json!({}),
        ),
    ] {
        let r = g.post(&url, &body).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{url}: {}", r.body);
        assert!(r.body.contains("single sign-on group"), "{url}: {}", r.body);
    }
    let status = g.get(&format!("{people}/{dana}/password-link")).await;
    assert_eq!(status.json()["refused"], "administrator_out_of_reach");
    // Nor can they lock or unlink that administrator's desktop app.
    sql(
        &s,
        "INSERT INTO devices (public_id, user_id, token_hash, name, platform, app_version, linked_at)
         SELECT 'dev-' || split_part(email, '@', 1), id, decode(md5(email), 'hex'), 'PC', 'windows', '1', 1
           FROM users WHERE role = 'administrator'",
    )
    .await;
    let own = ADMIN_EMAIL.split('@').next().unwrap();
    for change in ["lock", "unlink"] {
        let url = |name: &str| format!("/api/v1/admin/devices/dev-{name}/{change}");
        let r = g.post(&url(own), &json!({})).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{change}: {}", r.body);
        assert!(r.body.contains("single sign-on group"), "{}", r.body);
        let r = g.post(&url("lee"), &json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{change}: {}", r.body);
    }
    // The administrator from setup is untouched, and reaches them.
    assert_eq!(a.get(people).await.status, StatusCode::OK);
    // One through the group can block another one through it.
    let r = g.post(&format!("{people}/{lee}/block"), &block).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.confirm_password(ADMIN_PASSWORD).await;
    let sam = person_id(&s, "sam@example.net").await;
    let r = a.post(&format!("{people}/{sam}/block"), &block).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn group_administrators_cannot_make_a_group_of_their_own() {
    const ADMINS: &str = "SELECT count(*) FROM users WHERE role = 'administrator'";
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut g = browser(&s, 1);
    let spec = with_groups("sub-sam", "sam@example.net", &json!([GROUP]));
    let r = sign_in(&mut g, &idp, spec).await;
    assert_signed_in(&r, &g);
    assert_eq!(role(&mut g).await, "administrator");
    sql(&s, "UPDATE sessions SET confirmed_until = 9999999999").await;

    // Another group, or the same group from another place.
    for (field, value) in [("adminGroup", "other"), ("clientId", "another-client")] {
        let r = edit(&mut g, |b| {
            b[field] = json!(value);
            b["removeIdentityLinks"] = json!(true);
        })
        .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{field}: {}", r.body);
        assert!(r.body.contains("single sign-on group"), "{}", r.body);
    }
    // A provider of their own with a group, through the sign-in settings.
    let current = g.get("/api/v1/admin/settings/sign-in").await.json();
    let mut body = sign_in_body(&current);
    let mut own = setup_body(&idp)["signInMethods"]["singleSignOn"]["providers"][0].clone();
    own["buttonName"] = json!("Mine");
    own["adminGroup"] = json!("mine");
    body["singleSignOn"]["providers"]
        .as_array_mut()
        .unwrap()
        .push(own);
    let r = g.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("single sign-on group"), "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 2);

    // Everything else of the provider, and taking the group away, is allowed.
    let r = edit(&mut g, |b| b["buttonName"] = json!("Staff")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = edit(&mut g, |b| b["adminGroup"] = json!("")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 1);
    assert_eq!(role(&mut g).await, "user");
    // The log names who lost the role.
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM audit_log WHERE action = 'sso.provider_changed'
                AND details::jsonb -> 'providers' -> 'groupAdministrators' = '[\"sam@example.net\"]'::jsonb"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn the_role_goes_with_the_link_and_the_group_setting() {
    const ADMINS: &str = "SELECT count(*) FROM users WHERE role = 'administrator'";
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let spec = || with_groups("sub-sam", "sam@example.net", &json!([GROUP]));
    let mut g = browser(&s, 1);
    let r = sign_in(&mut g, &idp, spec()).await;
    assert_signed_in(&r, &g);
    assert_eq!(count(&s, ADMINS).await, 2);

    // Changing the group needs a fresh proof, and takes the role at once.
    let mut a = admin(&s).await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    assert_eq!(current["singleSignOn"]["providers"][0]["adminGroup"], GROUP);
    let mut body = sign_in_body(&current);
    body["singleSignOn"]["providers"][0]["adminGroup"] = json!("other");
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 2);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 1);
    assert_eq!(role(&mut g).await, "user");

    // Back again, and then Remove Link takes it.
    body["singleSignOn"]["providers"][0]["adminGroup"] = json!(GROUP);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut g = browser(&s, 2);
    let r = sign_in(&mut g, &idp, spec()).await;
    assert_signed_in(&r, &g);
    assert_eq!(count(&s, ADMINS).await, 2);
    let (provider, _) = row(&mut a, "sam@example.net").await;
    let sam = person_id(&s, "sam@example.net").await;
    let r = a
        .post(
            &format!("{PAGE}/providers/{provider}/people/{sam}/remove-link"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 1);
}

#[tokio::test]
async fn change_provider_sets_keeps_and_clears_the_group() {
    const ADMINS: &str = "SELECT count(*) FROM users WHERE role = 'administrator'";
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut g = browser(&s, 1);
    let spec = with_groups("sub-sam", "sam@example.net", &json!([GROUP]));
    let r = sign_in(&mut g, &idp, spec).await;
    assert_signed_in(&r, &g);
    assert_eq!(count(&s, ADMINS).await, 2);
    let mut a = admin(&s).await;
    let group = |r: &Res| r.json()["providers"][0]["adminGroup"].clone();
    assert_eq!(group(&a.get(PAGE).await), GROUP);

    // Left out, or the same with spaces: kept, and nothing to confirm.
    for value in [None, Some(json!(null)), Some(json!(format!(" {GROUP} ")))] {
        let r = edit(&mut a, |b| {
            if let Some(v) = value {
                b["adminGroup"] = v;
            }
        })
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(group(&r), GROUP);
    }
    assert_eq!(count(&s, ADMINS).await, 2);

    // Another or none: "Confirm It Is You", and the role goes at once.
    for value in ["other", " "] {
        let effects = check(&mut a, |b| b["adminGroup"] = json!(value)).await;
        assert_eq!(effects["confirmRequired"], true, "{value}");
        let r = edit(&mut a, |b| b["adminGroup"] = json!(value)).await;
        assert_eq!(r.code(), "confirm_required", "{}", r.body);
    }
    let r = edit(&mut a, |b| b["adminGroup"] = json!("x".repeat(257))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "adminGroup", "{}", r.body);
    assert_eq!(count(&s, ADMINS).await, 2);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(&mut a, |b| b["adminGroup"] = json!(" ")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(group(&r), Value::Null);
    assert_eq!(count(&s, ADMINS).await, 1);
    assert_eq!(role(&mut g).await, "user");
}

const USERS: &str = "wemailit-users";

fn assert_no_access(r: &Res, c: &Client<'_>) {
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(r), "/?sso=no_access");
    assert!(!c.cookies.contains_key(SESSION));
    assert!(!c.cookies.contains_key(PENDING));
}

/// "Only People In A Group", saved by the administrator from setup.
async fn let_groups_decide(a: &mut Client<'_>) {
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(a, |b| {
        b["newPeople"] = json!("group_members");
        b["usersGroup"] = json!(format!(" {USERS} "));
    })
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["usersGroup"], USERS);
}

#[tokio::test]
async fn groups_decide_who_gets_in_and_as_what() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut a = admin(&s).await;
    let_groups_decide(&mut a).await;
    let missing = |r: Res| r.json()["providers"][0]["groupsMissingAt"].clone();

    // In neither group, or with a near miss: refused, and nobody is created.
    for (n, groups) in [
        json!([]),
        json!(["staff", "WeMailIt-Users"]),
        json!("staff"),
    ]
    .iter()
    .enumerate()
    {
        let mut c = browser(&s, 1 + u8::try_from(n).unwrap());
        let r = sign_in(
            &mut c,
            &idp,
            with_groups("sub-sam", "sam@example.net", groups),
        )
        .await;
        assert_no_access(&r, &c);
        assert_eq!(refusals(&s).await[0], "not_in_group", "{groups}");
    }
    assert_eq!(missing(a.get(PAGE).await), Value::Null);
    // No list of groups: refused too, and the page says so until one arrives.
    for (n, groups) in [Value::Null, json!({ USERS: true })].iter().enumerate() {
        let mut c = browser(&s, 5 + u8::try_from(n).unwrap());
        let r = sign_in(
            &mut c,
            &idp,
            with_groups("sub-sam", "sam@example.net", groups),
        )
        .await;
        assert_no_access(&r, &c);
        assert_eq!(refusals(&s).await[0], "groups_missing", "{groups}");
    }
    assert!(missing(a.get(PAGE).await).is_i64());
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 1);

    // The users group: a user. The administrators group alone: an administrator.
    let mut c = browser(&s, 10);
    let spec = with_groups("sub-sam", "sam@example.net", &json!(["staff", USERS]));
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
    assert_eq!(role(&mut c).await, "user");
    assert_eq!(missing(a.get(PAGE).await), Value::Null);
    let mut g = browser(&s, 11);
    let spec = with_groups("sub-lee", "lee@example.net", &json!([GROUP]));
    let r = sign_in(&mut g, &idp, spec).await;
    assert_signed_in(&r, &g);
    assert_eq!(role(&mut g).await, "administrator");

    // Out of both: refused at the next sign-in, which ends the other sessions
    // and the role; the account stays. The administrator from setup is not touched.
    for (n, (sub, email)) in [
        ("sub-sam", "sam@example.net"),
        ("sub-lee", "lee@example.net"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut out = browser(&s, 20 + u8::try_from(n).unwrap());
        let r = sign_in(&mut out, &idp, with_groups(sub, email, &json!([]))).await;
        assert_no_access(&r, &out);
    }
    assert_eq!(session(&mut c).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(session(&mut g).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 3);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM users WHERE role = 'administrator'"
        )
        .await,
        1
    );
    assert_eq!(a.get(PAGE).await.status, StatusCode::OK);

    // Back in the group: the same person again.
    let mut back = browser(&s, 30);
    let spec = with_groups("sub-sam", "sam@example.net", &json!([USERS]));
    let r = sign_in(&mut back, &idp, spec).await;
    assert_signed_in(&r, &back);
    assert_eq!(count(&s, "SELECT count(*) FROM users").await, 3);
}

#[tokio::test]
async fn where_groups_decide_a_sign_in_lasts_one_day() {
    const LONGEST: &str = "SELECT max(expires_at - created_at) FROM sessions
         WHERE starts_with(method, 'sso')";
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let spec = || with_groups("sub-sam", "sam@example.net", &json!([USERS]));
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, spec()).await;
    assert_signed_in(&r, &c);
    assert_eq!(count(&s, LONGEST).await, 7 * 86_400);
    // Saving signs nobody out, but a session from before ends within a day too.
    let mut a = admin(&s).await;
    let_groups_decide(&mut a).await;
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert!(count(&s, LONGEST).await <= 86_400 + 60);
    let mut d = browser(&s, 2);
    let r = sign_in(&mut d, &idp, spec()).await;
    assert_signed_in(&r, &d);
    for _ in 0..2 {
        s.clock.advance(11 * 3600);
        assert_eq!(session(&mut d).await.status, StatusCode::OK);
    }
    s.clock.advance(3 * 3600);
    assert_eq!(session(&mut d).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_users_group_is_needed_confirmed_and_not_for_group_administrators() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut a = admin(&s).await;
    for group in [Value::Null, json!(" ")] {
        let r = edit(&mut a, |b| {
            b["newPeople"] = json!("group_members");
            b["usersGroup"] = group;
        })
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        assert_eq!(r.json()["fields"][0]["field"], "usersGroup", "{}", r.body);
    }
    let r = edit(&mut a, |b| b["usersGroup"] = json!(USERS)).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);

    // An administrator through the group cannot change either group.
    let_groups_decide(&mut a).await;
    let mut g = browser(&s, 1);
    let spec = with_groups("sub-lee", "lee@example.net", &json!([GROUP]));
    let r = sign_in(&mut g, &idp, spec).await;
    assert_signed_in(&r, &g);
    assert_eq!(role(&mut g).await, "administrator");
    sql(&s, "UPDATE sessions SET confirmed_until = 9999999999").await;
    let r = edit(&mut g, |b| b["usersGroup"] = json!("mine")).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    // Nor let everyone in, on either route.
    let r = edit(&mut g, |b| b["newPeople"] = json!("create_automatically")).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let current = g.get("/api/v1/admin/settings/sign-in").await.json();
    for (field, value) in [
        ("newPeople", "create_automatically"),
        ("usersGroup", "mine"),
    ] {
        let mut body = sign_in_body(&current);
        let p = &mut body["singleSignOn"]["providers"][0];
        p["adminGroup"] = json!(GROUP);
        p[field] = json!(value);
        let r = g.put("/api/v1/admin/settings/sign-in", &body).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{field}: {}", r.body);
    }
    let p = a.get(PAGE).await.json()["providers"][0].clone();
    assert_eq!(p["usersGroup"], USERS);
    assert_eq!(p["newPeople"], "group_members");

    // Left out, the users group stays, on either route.
    let r = edit(&mut g, |b| b["buttonName"] = json!("Staff")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["usersGroup"], USERS);
    let mut body = sign_in_body(&a.get("/api/v1/admin/settings/sign-in").await.json());
    body["singleSignOn"]["providers"][0]["adminGroup"] = json!(GROUP);
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let p = a.get(PAGE).await.json()["providers"][0].clone();
    assert_eq!(p["usersGroup"], USERS);

    // Off by the other administrator: not theirs to turn on again.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = edit(&mut a, |b| b["newPeople"] = json!("create_automatically")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = edit(&mut g, |b| b["newPeople"] = json!("group_members")).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

#[tokio::test]
async fn a_refusal_by_group_ends_only_what_came_through_the_provider() {
    const ALLOWED: &str = "SELECT count(*) FROM sso_relink_allowances";
    const ADMINS: &str = "SELECT count(*) FROM users WHERE role = 'administrator'";
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    link_administrator(&s, &idp).await;
    let mut a = admin(&s).await;
    let_groups_decide(&mut a).await;
    let mut g = browser(&s, 1);
    let spec = with_groups("sub-lee", "lee@example.net", &json!([GROUP]));
    let r = sign_in(&mut g, &idp, spec).await;
    assert_signed_in(&r, &g);
    let mut c = browser(&s, 2);
    let spec = with_groups("sub-sam", SAM, &json!([USERS]));
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);

    // No list of groups takes the role as well; the other person stays.
    let mut out = browser(&s, 3);
    let r = sign_in(&mut out, &idp, Spec::person("sub-lee", "lee@example.net")).await;
    assert_no_access(&r, &out);
    assert_eq!(session(&mut g).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(session(&mut c).await.status, StatusCode::OK);
    assert_eq!(count(&s, ADMINS).await, 1);

    // The administrator from setup, linked: refused here, otherwise untouched.
    let mut out = browser(&s, 6);
    let r = sign_in(&mut out, &idp, Spec::person("sub-dana", ADMIN_EMAIL)).await;
    assert_no_access(&r, &out);
    assert_eq!(a.get(PAGE).await.status, StatusCode::OK);
    assert_eq!(count(&s, ADMINS).await, 1);

    // A permission to link again is no way around the groups, and is kept.
    remove_link(&mut a, &s, SAM).await;
    assert_eq!(allow(&mut a, &s, SAM).await.status, StatusCode::OK);
    let mut out = browser(&s, 4);
    let r = sign_in(&mut out, &idp, with_groups("sub-sam", SAM, &json!([]))).await;
    assert_no_access(&r, &out);
    assert_eq!(count(&s, ALLOWED).await, 1);
    let mut back = browser(&s, 5);
    let r = sign_in(
        &mut back,
        &idp,
        with_groups("sub-sam", SAM, &json!([USERS])),
    )
    .await;
    assert_signed_in(&r, &back);
    assert_eq!(count(&s, ALLOWED).await, 0);
}

#[tokio::test]
async fn a_self_link_needs_a_group_where_groups_decide() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut a = admin(&s).await;
    let_groups_decide(&mut a).await;
    let mut c = lee(&s, 1).await;
    for (groups, why) in [
        (json!(["staff"]), Some("no_access")),
        (json!([USERS]), None),
    ] {
        c.confirm_password(common::USER_PASSWORD).await;
        let to = start_link(&mut c).await;
        let r = finish_link(&mut c, &idp, &to, with_groups("sub-lee", LEE, &groups)).await;
        match why {
            Some(why) => link_failed(&r, why),
            None => assert_eq!(location(&r), "/settings/sign-in-methods?sso=linked"),
        }
    }
}

#[tokio::test]
async fn administrators_test_a_saved_provider() {
    let idp = FakeIdp::start().await;
    let s = group_server(&idp).await;
    let mut a = admin(&s).await;
    let id = provider_id(&mut a).await;
    let url = format!("{PAGE}/providers/{id}/test");
    let r = a
        .post(&format!("{PAGE}/providers/nope/test"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // No proof is needed, and no code or secret is sent.
    let r = a.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json(),
        json!({ "outcome": "connected", "publicUrlSet": true })
    );
    assert_eq!(idp.token_requests(), 0);
    // Not cached.
    idp.patch_discovery(json!({ "issuer": format!("{}/", idp.issuer()) }));
    let r = a.post(&url, &json!({})).await;
    assert_eq!(r.json()["outcome"], "issuer_differs", "{}", r.body);

    // An ordinary person cannot.
    let mut c = browser(&s, 1);
    idp.patch_discovery(json!({}));
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "sam@example.net")).await;
    assert_signed_in(&r, &c);
    session(&mut c).await;
    let r = c.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Each test is recorded, without the secret; ten in 15 minutes.
    let rows: Vec<Value> = audit_entries(&mut a)
        .await
        .into_iter()
        .filter(|e| e["action"] == "sso.provider_tested")
        .collect();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|e| e["details"]
        == json!({
            "provider": SLUG, "host": "127.0.0.1", "privateNetwork": true,
            "outcome": "connected",
        })));
    for _ in 0..8 {
        let r = a.post(&url, &json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = a.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

/// What the provider sent is remembered for the person's mailbox
/// (`tests/sso_mail.rs`), also when it is not marked as verified: Authentik's
/// default. Every sign-in brings it up to date.
#[tokio::test]
async fn a_sign_in_remembers_the_address_the_provider_sent() {
    async fn sent(s: &TestServer) -> Vec<(String, Option<String>, bool)> {
        s.state
            .db()
            .call(|c| {
                Ok(c.query_map(
                    "SELECT subject, address, email_verified FROM sso_mail_sign_ins",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .await
            .unwrap()
    }
    let idp = FakeIdp::start().await;
    let mut body = setup_body(&idp);
    body["signInMethods"]["singleSignOn"]["providers"][0]["requireVerifiedEmail"] = json!(false);
    let s = server_with(&idp, body).await;
    let mut spec = Spec::person("sub-sam", "Sam@Example.net");
    spec.email_verified = false;
    let mut c = browser(&s, 1);
    let r = sign_in(&mut c, &idp, spec).await;
    assert_signed_in(&r, &c);
    assert_eq!(
        sent(&s).await,
        [(
            "sub-sam".to_owned(),
            Some("sam@example.net".to_owned()),
            false
        )]
    );
    // The provider set up at first connects nothing by itself.
    session(&mut c).await;
    let r = c
        .post("/api/v1/account/single-sign-on-mailbox/check", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_ne!(r.json()["state"], "connected", "{}", r.body);

    // Another address at the provider later: the person keeps theirs.
    let mut c = browser(&s, 2);
    let r = sign_in(&mut c, &idp, Spec::person("sub-sam", "ceo@example.net")).await;
    assert_signed_in(&r, &c);
    assert_eq!(
        sent(&s).await,
        [(
            "sub-sam".to_owned(),
            Some("ceo@example.net".to_owned()),
            true
        )]
    );
    let r = c.get("/api/v1/account/single-sign-on-mailbox").await;
    assert_eq!(r.json()["address"], "sam@example.net", "{}", r.body);
    assert_eq!(r.json()["state"], "no_mailbox", "{}", r.body);
}
