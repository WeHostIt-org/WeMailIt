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
    nonce: Option<String>,
    signer: Signer,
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
            nonce: None,
            signer: Signer::Es256,
        }
    }
}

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
    token_requests: usize,
    issued: Vec<String>,
    paths: Vec<String>,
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
            let expected_auth = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
            );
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
            let spec = st.next.clone().expect("a token spec");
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
        "iat": NOW,
        "exp": NOW + spec.exp_offset,
        "nonce": spec.nonce.clone().unwrap_or_else(|| nonce.to_owned()),
        "name": "Sam Rivera",
        "email_verified": spec.email_verified,
    });
    if let Some(e) = &spec.email {
        claims["email"] = json!(e);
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
        .call(move |c| Ok(c.execute_batch(&sql)?))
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
    // Saved once the administrator says the links may go.
    body["singleSignOn"]["removeIdentityLinks"] = json!(true);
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
