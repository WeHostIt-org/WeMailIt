//! Passkeys and security keys (design/mockups/passkeys.html, D1 to D33),
//! through the router with the manual clock and real PostgreSQL. A software
//! authenticator (ES256 with ring, CBOR written by hand) answers exactly as a
//! browser and an authenticator would.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use serde_json::{json, Value};
use wemailit_server::crypto::b64url;
use wemailit_server::throttle::{BackoffPolicy, Policies, WindowLimit};

const ORIGIN: &str = "https://webmail.example.com";
const RP_ID: &str = "webmail.example.com";
const USER: &str = "user@example.com";
const USER_ID: &str = "u-user-example-com";
const OTHER: &str = "other@example.com";
const THIRD: &str = "third@example.com";
const SESSION: &str = "__Host-wemailit_session";
const PENDING: &str = "__Host-wemailit_pending";
const CHALLENGE_COOKIE: &str = "__Host-wemailit_webauthn";

// ---------------------------------------------------------------------------
// A software authenticator
// ---------------------------------------------------------------------------

fn head(major: u8, n: usize, out: &mut Vec<u8>) {
    let m = major << 5;
    if n < 24 {
        out.push(m | u8::try_from(n).unwrap());
    } else if n <= 0xff {
        out.push(m | 0x18);
        out.push(u8::try_from(n).unwrap());
    } else {
        out.push(m | 0x19);
        out.extend_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
    }
}
fn int(v: i64, out: &mut Vec<u8>) {
    if v >= 0 {
        head(0, usize::try_from(v).unwrap(), out);
    } else {
        head(1, usize::try_from(-1 - v).unwrap(), out);
    }
}
fn bstr(b: &[u8], out: &mut Vec<u8>) {
    head(2, b.len(), out);
    out.extend_from_slice(b);
}
fn tstr(s: &str, out: &mut Vec<u8>) {
    head(3, s.len(), out);
    out.extend_from_slice(s.as_bytes());
}
fn sha256(b: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, b)
        .as_ref()
        .to_vec()
}
fn b64d(s: &Value) -> Vec<u8> {
    wemailit_server::webauthn::b64url_decode(s.as_str().unwrap()).unwrap()
}

const UP: u8 = 0x01;
const UV: u8 = 0x04;
const BE: u8 = 0x08;
const BS: u8 = 0x10;
const AT: u8 = 0x40;

/// One credential on a software authenticator.
struct Authn {
    key: EcdsaKeyPair,
    cred: Vec<u8>,
    count: u32,
    handle: Vec<u8>,
    origin: String,
    rp_id: String,
    /// Made as a synced passkey (BE and BS set at creation and after).
    synced: bool,
    /// Flags of the next answers instead of the usual ones.
    flags: Option<u8>,
    /// `crossOrigin` in the client data of the next answers.
    cross_origin: bool,
    /// `type` in the client data of the next `get` answers.
    get_type: &'static str,
}

impl Authn {
    fn new() -> Self {
        let rng = SystemRandom::new();
        let pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pk8.as_ref(), &rng).unwrap();
        let mut cred = vec![0u8; 32];
        rng.fill(&mut cred).unwrap();
        Self {
            key,
            cred,
            count: 0,
            handle: Vec::new(),
            origin: ORIGIN.to_owned(),
            rp_id: RP_ID.to_owned(),
            synced: false,
            flags: None,
            cross_origin: false,
            get_type: "webauthn.get",
        }
    }

    /// The credential id as the browser sends it.
    fn id(&self) -> String {
        b64url(&self.cred)
    }

    fn cose(&self) -> Vec<u8> {
        let p = self.key.public_key().as_ref();
        let mut o = Vec::new();
        head(5, 5, &mut o);
        int(1, &mut o);
        int(2, &mut o);
        int(3, &mut o);
        int(-7, &mut o);
        int(-1, &mut o);
        int(1, &mut o);
        int(-2, &mut o);
        bstr(&p[1..33], &mut o);
        int(-3, &mut o);
        bstr(&p[33..65], &mut o);
        o
    }

    fn client_data(&self, typ: &str, challenge: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{typ}","challenge":"{challenge}","origin":"{}","crossOrigin":{}}}"#,
            self.origin, self.cross_origin
        )
        .into_bytes()
    }

    /// `navigator.credentials.create()` with these options.
    fn create(&mut self, options: &Value, discoverable: bool, synced: bool) -> Value {
        assert_eq!(options["attestation"], "none", "D6");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"], "required",
            "D5"
        );
        assert_eq!(options["rp"]["id"], RP_ID);
        self.handle = b64d(&options["user"]["id"]);
        assert_eq!(self.handle.len(), 32, "the user handle is 32 random bytes");
        let cd = self.client_data("webauthn.create", options["challenge"].as_str().unwrap());
        self.synced = synced;
        let flags = UP | UV | AT | if synced { BE | BS } else { 0 };
        let mut ad = sha256(self.rp_id.as_bytes());
        ad.push(flags);
        ad.extend_from_slice(&0u32.to_be_bytes());
        ad.extend_from_slice(&[0u8; 16]);
        ad.extend_from_slice(&u16::try_from(self.cred.len()).unwrap().to_be_bytes());
        ad.extend_from_slice(&self.cred);
        ad.extend_from_slice(&self.cose());
        let mut att = Vec::new();
        head(5, 3, &mut att);
        tstr("fmt", &mut att);
        tstr("none", &mut att);
        tstr("attStmt", &mut att);
        head(5, 0, &mut att);
        tstr("authData", &mut att);
        bstr(&ad, &mut att);
        json!({
            "id": self.id(),
            "rawId": self.id(),
            "type": "public-key",
            "authenticatorAttachment": "platform",
            "response": {
                "clientDataJSON": b64url(&cd),
                "attestationObject": b64url(&att),
                "transports": ["internal", "hybrid", "carrier-pigeon"],
            },
            "clientExtensionResults": { "credProps": { "rk": discoverable } },
        })
    }

    /// `navigator.credentials.get()` with these options: the next counter.
    fn get(&mut self, options: &Value) -> Value {
        self.count += 1;
        self.answer(options["challenge"].as_str().unwrap(), self.count)
    }

    /// An answer with this counter (no change to the stored one).
    fn answer(&self, challenge: &str, count: u32) -> Value {
        let cd = self.client_data(self.get_type, challenge);
        let mut ad = sha256(self.rp_id.as_bytes());
        ad.push(
            self.flags
                .unwrap_or(UP | UV | if self.synced { BE | BS } else { 0 }),
        );
        ad.extend_from_slice(&count.to_be_bytes());
        let mut msg = ad.clone();
        msg.extend_from_slice(&sha256(&cd));
        let sig = self
            .key
            .sign(&SystemRandom::new(), &msg)
            .unwrap()
            .as_ref()
            .to_vec();
        json!({
            "id": self.id(),
            "rawId": self.id(),
            "type": "public-key",
            "response": {
                "clientDataJSON": b64url(&cd),
                "authenticatorData": b64url(&ad),
                "signature": b64url(&sig),
                "userHandle": b64url(&self.handle),
            },
            "clientExtensionResults": {},
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn server() -> TestServer {
    TestServer::builder().public_origin(ORIGIN).build()
}

fn server_with(p: &Policies) -> TestServer {
    TestServer::builder()
        .public_origin(ORIGIN)
        .throttle(p)
        .build()
}

fn keep_csrf(c: &mut Client<'_>, r: &Res) {
    if let Some(t) = r.json()["csrfToken"].as_str() {
        c.csrf = Some(t.to_owned());
    }
}

async fn signed_in<'a>(s: &'a TestServer, email: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login(email, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

/// Starts adding a key (after a proof); returns the options.
async fn register_begin(c: &mut Client<'_>, name: &str) -> Value {
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": name }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

/// Adds a key with `a` (after a proof); returns the finish answer.
async fn add_key(c: &mut Client<'_>, a: &mut Authn, name: &str) -> Value {
    let options = register_begin(c, name).await;
    let cred = a.create(&options, true, true);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": cred }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

/// A person with a password session and a sign-in passkey (which turned
/// two-step verification on). Returns their client, the key and the codes.
async fn person_with_passkey<'a>(
    s: &'a TestServer,
    email: &str,
) -> (Client<'a>, Authn, Vec<String>) {
    s.add_user(email, USER_PASSWORD).await;
    let mut c = signed_in(s, email).await;
    c.confirm_password(USER_PASSWORD).await;
    let mut a = Authn::new();
    let done = add_key(&mut c, &mut a, "Laptop").await;
    let codes = done["recoveryCodes"]
        .as_array()
        .expect("the first key turns two-step verification on with codes")
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    (c, a, codes)
}

async fn passkey_begin(c: &mut Client<'_>) -> Value {
    let r = c.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

async fn passkey_finish(c: &mut Client<'_>, answer: &Value) -> Res {
    let r = c
        .post(
            "/api/v1/auth/passkey/finish",
            &json!({ "credential": answer }),
        )
        .await;
    keep_csrf(c, &r);
    r
}

async fn passkey_sign_in(c: &mut Client<'_>, a: &mut Authn) -> Res {
    let options = passkey_begin(c).await;
    let answer = a.get(&options);
    passkey_finish(c, &answer).await
}

async fn confirm_key(c: &mut Client<'_>, a: &mut Authn) -> Res {
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let answer = a.get(&r.json());
    c.post(
        "/api/v1/account/confirm/passkey/finish",
        &json!({ "credential": answer }),
    )
    .await
}

fn refused(r: &Res) {
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials"),
        "{}",
        r.body
    );
}

/// The `reason`s of the audit rows with this action, oldest first.
fn reasons(s: &TestServer, action: &str) -> Vec<String> {
    let action = action.to_owned();
    s.dir.sql(move |c| {
        let rows: Vec<String> = c
            .query_map(
                "SELECT details FROM audit_log WHERE action = ?1 ORDER BY id",
                wemailit_sql::params![action],
                |r| r.get(0),
            )
            .unwrap();
        rows.iter()
            .map(|d| {
                serde_json::from_str::<Value>(d).unwrap()["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    })
}

fn actions(s: &TestServer) -> Vec<String> {
    s.dir.sql(|c| {
        c.query_map("SELECT action FROM audit_log ORDER BY id", [], |r| r.get(0))
            .unwrap()
    })
}

fn sql(s: &TestServer, statement: &'static str) {
    s.dir.sql(move |c| {
        c.execute(statement, []).unwrap();
    });
}

fn count(s: &TestServer, query: &'static str) -> i64 {
    s.dir
        .sql(move |c| c.query_row(query, [], |r| r.get(0)).unwrap())
}

async fn list(c: &mut Client<'_>) -> Value {
    let r = c.get("/api/v1/account/passkeys").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

fn contains(hay: &str, needle: &str) -> bool {
    hay.contains(needle)
}

async fn set_policy(a: &mut Client<'_>, policy: &str) {
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": policy, "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": false, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn local_accounts(s: &TestServer, on: bool) {
    s.dir.sql(move |c| {
        let mut si = wemailit_server::store::sign_in(c).unwrap().unwrap();
        si.local.enabled = on;
        wemailit_server::store::put_sign_in(c, &si, 1).unwrap();
    });
}

/// A session for a person with no WeMailIt password, as if they had signed in
/// with `method` (`mailbox_login` or `sso:example-sso`), with a fresh proof.
async fn injected_session<'a>(
    s: &'a TestServer,
    email: &'static str,
    method: &'static str,
    first_step: &'static str,
) -> Client<'a> {
    // 43 characters, as a real session token.
    let token = if method == "mailbox_login" {
        "m".repeat(43)
    } else {
        "s".repeat(43)
    };
    let hash = wemailit_server::crypto::hash_token(&token);
    let now = s.clock.now();
    s.state
        .db()
        .call(move |c| {
            let id = wemailit_server::store::insert_user(
                c,
                &wemailit_server::store::NewUser {
                    public_id: &format!("u-{}", email.replace(['@', '.'], "-")),
                    email,
                    name: "Injected Person",
                    role: wemailit_server::store::Role::User,
                    two_step_setup_required: false,
                },
                1,
            )?;
            wemailit_server::store::insert_session(
                c,
                &wemailit_server::store::NewSession {
                    token_hash: &hash,
                    public_id: &format!("s-{id}"),
                    user_id: id,
                    kind: wemailit_server::store::SessionKind::Standard,
                    idle_timeout: 3600,
                    expires_at: now + 36_000,
                    client_ip: None,
                    method,
                    second_step: wemailit_server::store::SecondStep::None,
                    first_step,
                    passkey_id: None,
                    label: "Test",
                    verified_endpoint: None,
                },
                now,
            )?;
            wemailit_server::store::set_session_confirmed_until(c, &hash, now + 300)
        })
        .await
        .unwrap();
    let mut c = s.client();
    c.cookies.insert(SESSION.into(), token);
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut c, &r);
    c
}

// ---------------------------------------------------------------------------
// D3: only on https
// ---------------------------------------------------------------------------

/// Without an https public URL passkeys do not work at all, and the headers
/// allow WebAuthn on our own origin only (D3).
#[tokio::test]
async fn passkeys_need_an_https_public_url() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    let mut c = s.client();
    let r = c.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "passkeys_unavailable"),
        "{}",
        r.body
    );
    let pp = r.headers["permissions-policy"].to_str().unwrap();
    assert!(pp.contains("publickey-credentials-get=(self)"), "{pp}");
    s.add_user(USER, USER_PASSWORD).await;
    let mut u = signed_in(&s, USER).await;
    assert_eq!(list(&mut u).await["addBlocked"], "unavailable");
    u.confirm_password(USER_PASSWORD).await;
    let r = u
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Laptop" }),
        )
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");

    // An http address other than localhost is not a relying party either.
    let s = TestServer::builder()
        .public_origin("http://webmail.example.com")
        .insecure_cookies()
        .build();
    let r = s
        .client()
        .post("/api/v1/auth/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
}

// ---------------------------------------------------------------------------
// Adding a passkey and signing in with it
// ---------------------------------------------------------------------------

/// A WeMailIt-password session adds a sign-in passkey after a proof that is
/// used up (D10, D29); the first key turns two-step verification on with
/// recovery codes (D9); the passkey then signs in alone, recorded under its
/// root (D7, D22). Nothing secret is shown (D2, D8).
#[tokio::test]
async fn a_password_session_adds_a_passkey_that_signs_in() {
    let s = server();
    let _ = s.set_up().await;
    s.add_user(USER, USER_PASSWORD).await;
    let mut c = signed_in(&s, USER).await;
    let l = list(&mut c).await;
    assert_eq!(l["keys"], json!([]));
    assert_eq!(l["addUse"], "sign_in");
    assert_eq!(l["addBlocked"], Value::Null);
    assert_eq!(l["twoStepOn"], false);
    assert_eq!(l["maxKeys"], 10);

    // A fresh proof is needed, and starting uses it up (D29).
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Laptop" }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");
    c.confirm_password(USER_PASSWORD).await;
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "  " }),
        )
        .await;
    assert_eq!(r.field_errors(), vec!["name"]);
    let options = register_begin(&mut c, "Laptop").await;
    assert!(c.cookies.contains_key(CHALLENGE_COOKIE));
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Second" }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required", "one proof, one key");
    assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(options["user"]["name"], USER);
    assert!(!options["user"]["id"]
        .as_str()
        .unwrap()
        .contains(&b64url(USER.as_bytes())));
    let algs: Vec<i64> = options["pubKeyCredParams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["alg"].as_i64().unwrap())
        .collect();
    assert_eq!(algs, vec![-7, -8, -257]);
    assert_eq!(options["extensions"]["credProps"], true);

    let mut a = Authn::new();
    let cred = a.create(&options, true, true);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": cred }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let done = r.json();
    assert_eq!(done["recoveryCodes"].as_array().unwrap().len(), 10, "D9");
    assert_eq!(done["key"]["use"], "sign_in");
    assert_eq!(done["key"]["label"], "passkey");
    assert_eq!(done["key"]["synced"], true);
    assert_eq!(done["key"]["state"], "usable");
    assert!(!c.cookies.contains_key(CHALLENGE_COOKIE));
    // The same answer again: the challenge was used.
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": cred }),
        )
        .await;
    assert_eq!(r.code(), "challenge_expired");
    let l = list(&mut c).await;
    assert_eq!(l["twoStepOn"], true);
    assert_eq!(l["recoveryCodesLeft"], 10);
    assert_eq!(l["keys"].as_array().unwrap().len(), 1);
    // Transports are filtered to the known ones.
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE transports = 'internal,hybrid'"
        ),
        1
    );

    // Sign in with the passkey alone: discoverable, nothing listed (D2).
    let mut p = s.client();
    let options = passkey_begin(&mut p).await;
    assert_eq!(options["allowCredentials"], json!([]));
    assert_eq!(options["userVerification"], "required");
    assert_eq!(options["rpId"], RP_ID);
    let answer = a.get(&options);
    let r = passkey_finish(&mut p, &answer).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(p.cookies.contains_key(SESSION));
    assert!(!p.cookies.contains_key(CHALLENGE_COOKIE));
    assert_eq!(r.json()["session"]["method"], "local_accounts", "D7");
    // Used once.
    let r = passkey_finish(&mut p, &answer).await;
    assert_eq!(r.code(), "challenge_expired");
    // Recorded under the root, with both steps and the key (D22).
    let row: (String, String, String, bool) = s.dir.sql(|c| {
        c.query_row(
            "SELECT method, first_step, second_step, passkey_id IS NOT NULL FROM sessions
              WHERE first_step = 'passkey'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    });
    assert_eq!(
        row,
        (
            "local_accounts".to_owned(),
            "passkey".to_owned(),
            "passkey".to_owned(),
            true
        )
    );
    let sec = p.get("/api/v1/account/security").await.json();
    let me = sec["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["current"] == true)
        .unwrap()
        .clone();
    assert_eq!(me["passkey"], true);
    assert_eq!(me["secondStep"], "passkey");
    assert_eq!(sec["confirm"]["passkeyOffered"], true);
    // A passkey session adds sign-in keys too (same root).
    assert_eq!(list(&mut p).await["addUse"], "sign_in");
    let l = list(&mut p).await;
    assert!(l["keys"][0]["lastUsedAt"].is_i64());

    // No credential id or public key in any response so far (the first key's
    // options listed nothing to exclude; sign-in lists nothing, D2), and no
    // user handle outside the creation options.
    let cose = b64url(&a.cose());
    for log in c.log.iter().chain(p.log.iter()) {
        assert!(!contains(log, &cose), "{log}");
        assert!(!contains(log, &a.id()), "{log}");
    }
    let views = [list(&mut c).await.to_string(), sec.to_string()];
    for v in &views {
        assert!(!v.contains(&b64url(&a.handle)), "{v}");
    }
    let audit: Vec<String> = s.dir.sql(|c| {
        c.query_map("SELECT details FROM audit_log", [], |r| r.get(0))
            .unwrap()
    });
    for d in &audit {
        assert!(!d.contains(&a.id()) && !d.contains(&cose), "{d}");
    }
    let acts = actions(&s);
    assert!(acts.contains(&"passkey.added".to_owned()));
    assert!(acts.contains(&"two_step.turned_on".to_owned()));
}

/// The first key ends the person's other sessions (D9), and later keys
/// list the earlier ones in `excludeCredentials`; a duplicate is refused.
#[tokio::test]
async fn the_first_key_ends_other_sessions_and_duplicates_are_refused() {
    let s = server();
    let _ = s.set_up().await;
    s.add_user(USER, USER_PASSWORD).await;
    let mut other = signed_in(&s, USER).await;
    let (mut c, mut a, codes) = {
        let mut c = signed_in(&s, USER).await;
        c.confirm_password(USER_PASSWORD).await;
        let mut a = Authn::new();
        let done = add_key(&mut c, &mut a, "Laptop").await;
        let codes: Vec<String> = done["recoveryCodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_owned())
            .collect();
        (c, a, codes)
    };
    assert_eq!(
        other.get("/api/v1/account/passkeys").await.status,
        StatusCode::UNAUTHORIZED
    );
    // With two-step on, the password no longer confirms; a key does (D14).
    let r = c
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": USER_PASSWORD }),
        )
        .await;
    assert_ne!(r.status, StatusCode::OK);
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let options = register_begin(&mut c, "Again").await;
    assert_eq!(
        options["excludeCredentials"][0]["id"].as_str().unwrap(),
        a.id()
    );
    // The same authenticator answering again: refused, nothing added.
    let cred = a.create(&options, true, false);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": cred }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "key_refused")
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM passkeys"), 1);
    // A second key keeps the codes (two-step was already on).
    let r = c
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut b = Authn::new();
    let done = add_key(&mut c, &mut b, "Phone").await;
    assert_eq!(done["recoveryCodes"], Value::Null);
    assert_eq!(list(&mut c).await["keys"].as_array().unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// D31, D18: every refusal of a passkey sign-in is the same
// ---------------------------------------------------------------------------

#[tokio::test]
async fn passkey_sign_in_refusals_are_uniform_and_audited() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    let (_d, mut b, _) = person_with_passkey(&s, OTHER).await;
    let (_e, mut e, _) = person_with_passkey(&s, THIRD).await;
    let mut p = s.client();
    // Every refusal, to compare them whole at the end.
    let mut seen: Vec<Res> = Vec::new();

    // Wrong user handle (another person's): user_handle.
    let options = passkey_begin(&mut p).await;
    let mut answer = a.get(&options);
    answer["response"]["userHandle"] = json!(b64url(&b.handle));
    seen.push(refusal(passkey_finish(&mut p, &answer).await));
    // No user handle at all.
    let options = passkey_begin(&mut p).await;
    let mut answer = a.get(&options);
    answer["response"]["userHandle"] = Value::Null;
    seen.push(refusal(passkey_finish(&mut p, &answer).await));
    // An unknown key.
    let mut stranger = Authn::new();
    stranger.handle.clone_from(&a.handle);
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(
        passkey_finish(&mut p, &stranger.get(&options)).await,
    ));
    // A bad signature.
    let options = passkey_begin(&mut p).await;
    let mut answer = a.get(&options);
    let mut sig = b64d(&answer["response"]["signature"]);
    let last = sig.len() - 1;
    sig[last] ^= 1;
    answer["response"]["signature"] = json!(b64url(&sig));
    seen.push(refusal(passkey_finish(&mut p, &answer).await));
    // Another origin in the signed client data.
    let options = passkey_begin(&mut p).await;
    a.origin = "https://evil.example.net".into();
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    a.origin = ORIGIN.into();
    // User verification not done (D5).
    let options = passkey_begin(&mut p).await;
    a.flags = Some(UP | BE | BS);
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    // Backup eligibility differs from the stored one (L8).
    let options = passkey_begin(&mut p).await;
    a.flags = Some(UP | UV);
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    a.flags = None;
    // Another relying party id hash in the authenticator data.
    let options = passkey_begin(&mut p).await;
    a.rp_id = "evil.example.net".into();
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    a.rp_id = RP_ID.into();
    // `crossOrigin: true` in the client data.
    let options = passkey_begin(&mut p).await;
    a.cross_origin = true;
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    a.cross_origin = false;
    // A `webauthn.create` answer sent to the sign-in route.
    let options = passkey_begin(&mut p).await;
    a.get_type = "webauthn.create";
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    a.get_type = "webauthn.get";
    // The person is blocked.
    sql(
        &s,
        "UPDATE users SET disabled = TRUE WHERE email = 'other@example.com'",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &b.get(&options)).await));
    sql(
        &s,
        "UPDATE users SET disabled = FALSE WHERE email = 'other@example.com'",
    );
    // A provisional person (added, not yet joined) never signs in with a key.
    sql(
        &s,
        "UPDATE users SET provisional = TRUE WHERE email = 'other@example.com'",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &b.get(&options)).await));
    sql(
        &s,
        "UPDATE users SET provisional = FALSE WHERE email = 'other@example.com'",
    );
    // A key that is second step only never signs in (D11, N1).
    sql(
        &s,
        "UPDATE passkeys SET key_use = 'second_step', root_method = NULL
          WHERE user_id = (SELECT id FROM users WHERE email = 'other@example.com')",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &b.get(&options)).await));
    // The same key of an administrator: the administrator's root (D13).
    sql(
        &s,
        "UPDATE users SET role = 'administrator' WHERE email = 'other@example.com'",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &b.get(&options)).await));
    // A key made for another address (D4).
    sql(
        &s,
        "UPDATE passkeys SET rp_id = 'old.example.com'
          WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    sql(
        &s,
        "UPDATE passkeys SET rp_id = 'webmail.example.com'
          WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    // A removed key (marked and kept, D15).
    sql(
        &s,
        "UPDATE passkeys SET removed_at = 1, removed_by = 'test', removed_reason = 'removed'
          WHERE user_id = (SELECT id FROM users WHERE email = 'third@example.com')",
    );
    let options = passkey_begin(&mut p).await;
    seen.push(refusal(passkey_finish(&mut p, &e.get(&options)).await));
    // Local Accounts turned off after the challenge was given (D33, N4).
    let options = passkey_begin(&mut p).await;
    local_accounts(&s, false);
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));
    let r = p.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(r.code(), "passkeys_unavailable");
    local_accounts(&s, true);
    // The person has no password any more.
    let options = passkey_begin(&mut p).await;
    sql(
        &s,
        "DELETE FROM password_credentials
          WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    seen.push(refusal(passkey_finish(&mut p, &a.get(&options)).await));

    assert_eq!(
        reasons(&s, "auth.passkey_refused"),
        vec![
            "user_handle",
            "user_handle",
            "unknown_key",
            "bad_signature",
            "wrong_origin",
            "user_not_verified",
            "bad_backup_flags",
            "wrong_rp_id",
            "cross_origin",
            "wrong_type",
            "blocked",
            "provisional",
            "second_step_key",
            "administrator_root",
            "old_address",
            "removed",
            "local_accounts_off",
            "no_password",
        ]
    );
    // Every refusal is the same response: status, body and every header.
    assert_eq!(seen.len(), 18);
    let first = &seen[0];
    for r in &seen[1..] {
        assert_eq!(r.status, first.status);
        assert_eq!(r.body, first.body);
        assert_eq!(r.headers, first.headers);
    }
    assert!(!first.headers.contains_key("set-cookie"));
    assert!(!p.cookies.contains_key(SESSION));
}

/// Checks a refused passkey sign-in and hands it back for comparison.
fn refusal(r: Res) -> Res {
    refused(&r);
    r
}

/// Passkey sign-in turned off by the administrator: begin says so; a
/// challenge given before is refused; sessions it opened end; keys stay.
#[tokio::test]
async fn turning_passkey_sign_in_off_ends_its_sessions_and_keeps_the_keys() {
    let s = server();
    let mut admin = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    let mut q = s.client();
    let options = passkey_begin(&mut q).await;

    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": false, "secondStep": true }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": false, "secondStep": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signIn"], false);
    assert_eq!(
        p.get("/api/v1/account/passkeys").await.status,
        StatusCode::UNAUTHORIZED,
        "the passkey session ended"
    );
    assert_eq!(
        c.get("/api/v1/account/passkeys").await.status,
        StatusCode::OK,
        "the password session stays"
    );
    refused(&passkey_finish(&mut q, &a.get(&options)).await);
    assert_eq!(
        q.post("/api/v1/auth/passkey/begin", &json!({}))
            .await
            .code(),
        "passkeys_unavailable"
    );
    assert_eq!(list(&mut c).await["keys"].as_array().unwrap().len(), 1);
    assert_eq!(list(&mut c).await["signInAllowed"], false);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "passkey_sign_in_off"
    );
}

// ---------------------------------------------------------------------------
// D17, D23: challenges
// ---------------------------------------------------------------------------

#[tokio::test]
async fn challenges_are_used_once_bound_to_the_browser_and_expire() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;

    // Another browser (no challenge cookie) cannot use this browser's
    // challenge, and the attempt uses it up (taken out before checking).
    let mut p = s.client();
    let options = passkey_begin(&mut p).await;
    let answer = a.get(&options);
    let mut other = s.client();
    let r = passkey_finish(&mut other, &answer).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "challenge_expired")
    );
    assert_eq!(
        passkey_finish(&mut p, &answer).await.code(),
        "challenge_expired"
    );

    // A challenge lives 5 minutes.
    let options = passkey_begin(&mut p).await;
    s.clock.advance(301);
    let r = passkey_finish(&mut p, &a.get(&options)).await;
    assert_eq!(r.code(), "challenge_expired");
    // An expired challenge is not a failed sign-in (D17).
    assert_eq!(reasons(&s, "auth.passkey_refused"), Vec::<String>::new());

    // A challenge for another purpose is not a sign-in challenge.
    let mut c2 = s.client();
    assert_eq!(
        passkey_sign_in(&mut c2, &mut a).await.status,
        StatusCode::OK
    );
    let r = c2
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let answer = a.get(&r.json());
    let mut cookie_jar = s.client();
    cookie_jar.cookies = c2.cookies.clone();
    cookie_jar.cookies.remove(SESSION);
    let r = passkey_finish(&mut cookie_jar, &answer).await;
    assert_eq!(r.code(), "challenge_expired");

    // At most 50 wait per address: the 51st drops the oldest.
    let mut first = s.client();
    let oldest = passkey_begin(&mut first).await;
    for _ in 0..50 {
        let mut x = s.client();
        passkey_begin(&mut x).await;
    }
    let r = passkey_finish(&mut first, &a.get(&oldest)).await;
    assert_eq!(r.code(), "challenge_expired");
    assert!(s.state.passkey_challenges().len() <= 50);
}

/// Refused passkey sign-ins count as failed sign-ins for the address; a
/// challenge has its own limit per address.
#[tokio::test]
async fn passkey_sign_ins_are_rate_limited() {
    let p = Policies {
        login_ip_failures: WindowLimit {
            max: 3,
            window: 600,
        },
        ..Policies::default()
    };
    let s = server_with(&p);
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut c = s.client();
    let mut stranger = Authn::new();
    for _ in 0..3 {
        let options = passkey_begin(&mut c).await;
        refused(&passkey_finish(&mut c, &stranger.get(&options)).await);
    }
    let options = passkey_begin(&mut c).await;
    let r = passkey_finish(&mut c, &a.get(&options)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));

    let p = Policies {
        passkey_challenges_ip: WindowLimit { max: 2, window: 60 },
        ..Policies::default()
    };
    let s = server_with(&p);
    let _ = s.set_up().await;
    let mut c = s.client();
    passkey_begin(&mut c).await;
    passkey_begin(&mut c).await;
    let r = c.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // Another address is not limited by this one.
    let mut d = s.client();
    d.ip = "198.51.100.20:40000".parse().unwrap();
    passkey_begin(&mut d).await;
}

/// Cross-site requests are refused before anything else (CSRF).
#[tokio::test]
async fn passkey_routes_refuse_cross_site_requests_and_missing_tokens() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, _a, _) = person_with_passkey(&s, USER).await;
    let mut x = s.client();
    x.origin = Some("https://evil.example.net".into());
    let r = x.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(r.code(), "csrf_rejected");
    let r = x.post("/api/v1/auth/passkey/finish", &json!({})).await;
    assert_eq!(r.code(), "csrf_rejected");
    // Session routes need the CSRF token.
    let token = c.csrf.take();
    for (path, body) in [
        (
            "/api/v1/account/passkeys/register/begin",
            json!({ "name": "X" }),
        ),
        ("/api/v1/account/confirm/passkey/begin", json!({})),
        ("/api/v1/account/passkeys/password-change-review", json!({})),
    ] {
        assert_eq!(c.post(path, &body).await.code(), "csrf_rejected", "{path}");
    }
    c.csrf = token;
}

// ---------------------------------------------------------------------------
// D8: a security key as the second step
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_security_key_is_the_second_step_and_wrong_keys_count() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    let (_d, mut b, _) = person_with_passkey(&s, OTHER).await;

    let mut p = s.client();
    let r = p.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    let pending = r.json();
    assert_eq!(pending["stage"], "code");
    assert_eq!(pending["securityKeyOffered"], true);
    assert_eq!(pending["codeOffered"], true);
    assert_eq!(pending["appOffered"], false, "keys only: no code field");

    // CSRF token needed.
    let token = p.csrf.take();
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    p.csrf = token;
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options = r.json();
    // Only this person's keys, after the first step.
    let listed: Vec<&str> = options["allowCredentials"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec![a.id().as_str()]);

    // Another person's key: refused, and counted.
    let r = p
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": b.get(&options) }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "key_refused"),
        "{}",
        r.body
    );
    assert_eq!(
        reasons(&s, "passkey.refused").last().unwrap(),
        "not_this_person"
    );
    // The right key.
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    let r = p
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["session"]["method"], "local_accounts");
    assert!(p.cookies.contains_key(SESSION));
    assert!(!p.cookies.contains_key(PENDING));
    let second: String = s.dir.sql(|c| {
        c.query_row(
            "SELECT second_step FROM sessions WHERE second_step = 'security_key'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(second, "security_key");
}

/// Wrong keys at the second step count towards the same lock as wrong codes.
#[tokio::test]
async fn wrong_keys_lock_the_second_step_like_wrong_codes() {
    // Three free failures, then a lock of ten minutes.
    let policies = Policies {
        two_step_codes: BackoffPolicy {
            free_failures: 3,
            base: 600,
            max: 600,
            forget_after: 3600,
        },
        ..Policies::default()
    };
    let s = server_with(&policies);
    let _ = s.set_up().await;
    let (_c, mut a, codes) = person_with_passkey(&s, USER).await;
    let (_d, mut b, _) = person_with_passkey(&s, OTHER).await;
    let mut p = s.client();
    let r = p.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    // Exactly three wrong keys are refused as wrong keys.
    for _ in 0..3 {
        let r = p
            .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let r = p
            .post(
                "/api/v1/auth/two-step/security-key/finish",
                &json!({ "credential": b.get(&r.json()) }),
            )
            .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, "key_refused"),
            "{}",
            r.body
        );
    }
    // Then the lock: begin still gives a challenge (it checks nothing), but
    // the right key's answer is refused with 429 at finish.
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = p
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    // The same lock holds for a recovery code: it is one lock per account.
    let r = p
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": codes[0] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(!p.cookies.contains_key(SESSION));
}

// ---------------------------------------------------------------------------
// D30, D9, D32: a key at the set-up stage, and turning two-step on with a key
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_security_key_can_be_added_at_the_set_up_stage() {
    let s = server();
    let mut admin = s.set_up().await;
    s.add_user(USER, USER_PASSWORD).await;
    set_policy(&mut admin, "everyone").await;
    let mut p = s.client();
    let r = p.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    assert_eq!(r.json()["stage"], "set_up");
    assert_eq!(r.json()["securityKeyOffered"], true);
    let r = p
        .post(
            "/api/v1/auth/two-step/setup/security-key/begin",
            &json!({ "name": "Blue Key" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options = r.json();
    assert_eq!(
        options["authenticatorSelection"]["residentKey"], "discouraged",
        "always second step only here"
    );
    let mut a = Authn::new();
    let r = p
        .post(
            "/api/v1/auth/two-step/setup/security-key/finish",
            &json!({ "credential": a.create(&options, false, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let g = p.get("/api/v1/auth/two-step").await.json();
    assert_eq!(g["stage"], "codes");
    // No codes yet: finish waits for them.
    let r = p
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step");
    let r = p
        .post("/api/v1/auth/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.json()["codes"].as_array().unwrap().len(), 10);
    let r = p
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut p, &r);
    let l = list(&mut p).await;
    assert_eq!(l["keys"][0]["use"], "second_step");
    assert_eq!(l["keys"][0]["label"], "security_key");
    assert_eq!(l["twoStepOn"], true);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE second_step = 'security_key'"
        ),
        1
    );
    // A second-step key does not sign in.
    let mut q = s.client();
    refused(&passkey_sign_in(&mut q, &mut a).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "second_step_key"
    );
}

/// Turning two-step off keeps sign-in passkeys (D32); when the policy then
/// requires two-step, a password sign-in asks for the key and the key turns
/// it on (D9), and a passkey sign-in asks to save codes first.
#[tokio::test]
async fn a_key_turns_two_step_on_when_the_policy_requires_it() {
    let s = server();
    let mut admin = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let l = list(&mut c).await;
    assert_eq!(l["twoStepOn"], false);
    assert_eq!(
        l["keys"].as_array().unwrap().len(),
        1,
        "D32: sign-in keys stay"
    );
    set_policy(&mut admin, "everyone").await;

    // Password, then the key turns two-step on.
    let mut p = s.client();
    let r = p.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    assert_eq!(r.json()["stage"], "code");
    assert_eq!(r.json()["codeOffered"], false);
    assert_eq!(r.json()["securityKeyOffered"], true);
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    let r = p
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"], Value::Null);
    assert_eq!(
        p.get("/api/v1/auth/two-step").await.json()["stage"],
        "codes"
    );
    let r = p
        .post("/api/v1/auth/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = p
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        c.get("/api/v1/account/passkeys").await.status,
        StatusCode::UNAUTHORIZED,
        "turning on ended the other sessions"
    );
    keep_csrf(&mut p, &r);

    // Off again; now a passkey sign-in opens a pending sign-in at `codes`.
    let codes = p
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    let r = p
        .post(
            "/api/v1/account/confirm/passkey/finish",
            &json!({ "credential": a.get(&codes.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    set_policy(&mut admin, "optional").await;
    let r = p.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    set_policy(&mut admin, "everyone").await;
    let mut q = s.client();
    let r = passkey_sign_in(&mut q, &mut a).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(r.json()["stage"], "codes");
    assert!(q.cookies.contains_key(PENDING));
    let r = q
        .post("/api/v1/auth/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = q
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE first_step = 'passkey' AND second_step = 'passkey'"
        ),
        1
    );
}

/// Turn Off removes second-step keys always and sign-in keys when asked
/// (D32), marked and kept.
#[tokio::test]
async fn turning_two_step_off_removes_second_step_keys() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, codes) = person_with_passkey(&s, USER).await;
    let r = c
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut b = Authn::new();
    add_key(&mut c, &mut b, "Second").await;
    sql(
        &s,
        "UPDATE passkeys SET key_use = 'second_step', root_method = NULL WHERE name = 'Second'",
    );
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let names: Vec<String> = list(&mut c).await["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, vec!["Laptop"]);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_reason = 'two_step_turned_off'"
        ),
        1
    );
    // With the box ticked, every key goes (after turning it on again).
    let options = register_begin_after(&mut c, &mut a).await;
    let mut d = Authn::new();
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": d.create(&options, true, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            "/api/v1/account/two-step/disable",
            &json!({ "alsoRemovePasskeys": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(list(&mut c).await["keys"], json!([]));
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys"),
        3,
        "kept, marked"
    );
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        0
    );
}

/// A proof with the key, then the options for another key.
async fn register_begin_after(c: &mut Client<'_>, a: &mut Authn) -> Value {
    assert_eq!(confirm_key(c, a).await.status, StatusCode::OK);
    register_begin(c, "Another").await
}

// ---------------------------------------------------------------------------
// D14: Confirm It Is You with a key
// ---------------------------------------------------------------------------

#[tokio::test]
async fn confirm_it_is_you_with_a_key() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let (_d, mut b, _) = person_with_passkey(&s, OTHER).await;
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options = r.json();
    assert_eq!(options["allowCredentials"].as_array().unwrap().len(), 1);
    // Another person's key.
    let r = c
        .post(
            "/api/v1/account/confirm/passkey/finish",
            &json!({ "credential": b.get(&options) }),
        )
        .await;
    assert_eq!(r.code(), "key_refused");
    let r = confirm_key(&mut c, &mut a).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let until = r.json()["confirmedUntil"].as_i64().unwrap();
    assert_eq!(until, s.clock.now() + 300);
    // Keys as a second step off: no key confirms.
    sql(
        &s,
        "UPDATE two_step_settings SET security_keys_second_step = FALSE",
    );
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
}

// ---------------------------------------------------------------------------
// D15, D24: remove, replace, rename
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remove_replace_and_rename() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, codes) = person_with_passkey(&s, USER).await;
    let key_id = list(&mut c).await["keys"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Rename: one line, 1 to 64 characters.
    let path = format!("/api/v1/account/passkeys/{key_id}");
    assert_eq!(
        c.put(&path, &json!({ "name": "x".repeat(65) }))
            .await
            .field_errors(),
        vec!["name"]
    );
    assert_eq!(
        c.put(&path, &json!({ "name": "Work\nLaptop" }))
            .await
            .field_errors(),
        vec!["name"]
    );
    assert_eq!(
        c.put(&path, &json!({ "name": "Work Laptop" })).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(list(&mut c).await["keys"][0]["name"], "Work Laptop");

    // Replace: the old key goes in the same step (D15); its session ends.
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "New Laptop", "replaces": key_id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut b = Authn::new();
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": b.create(&r.json(), true, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let l = list(&mut c).await;
    assert_eq!(l["keys"].as_array().unwrap().len(), 1);
    assert_eq!(l["keys"][0]["name"], "New Laptop");
    assert_eq!(
        p.get("/api/v1/account/passkeys").await.status,
        StatusCode::UNAUTHORIZED
    );
    let mut q = s.client();
    refused(&passkey_sign_in(&mut q, &mut a).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "removed"
    );

    // Remove needs a proof; the last second step with no codes left cannot
    // be removed (D15); with codes it can.
    let new_id = l["keys"][0]["id"].as_str().unwrap().to_owned();
    let remove = format!("/api/v1/account/passkeys/{new_id}/remove");
    assert_eq!(c.post(&remove, &json!({})).await.code(), "confirm_required");
    assert_eq!(codes.len(), 10);
    // Use the codes up through the database (the person has none left).
    sql(
        &s,
        "DELETE FROM recovery_codes WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    assert_eq!(confirm_key(&mut c, &mut b).await.status, StatusCode::OK);
    let r = c.post(&remove, &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    // With codes again, it can.
    let r = c
        .post("/api/v1/account/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(confirm_key(&mut c, &mut b).await.status, StatusCode::OK);
    let r = c.post(&remove, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["recoveryCodesLeft"], 10);
    let l = list(&mut c).await;
    assert_eq!(l["keys"], json!([]));
    assert_eq!(l["twoStepOn"], true, "two-step stays on");
    // Nothing is deleted: both keys are kept, marked.
    assert_eq!(count(&s, "SELECT COUNT(*) FROM passkeys"), 2);
    let reasons_kept: Vec<String> = s.dir.sql(|c| {
        c.query_map("SELECT removed_reason FROM passkeys ORDER BY id", [], |r| {
            r.get(0)
        })
        .unwrap()
    });
    assert_eq!(reasons_kept, vec!["replaced", "removed"]);
    // A removed key cannot be renamed or removed again.
    assert_eq!(
        c.put(
            &format!("/api/v1/account/passkeys/{new_id}"),
            &json!({ "name": "Back" })
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
}

/// At most ten keys (D24).
#[tokio::test]
async fn at_most_ten_keys() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    for i in 0..9 {
        assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
        let mut k = Authn::new();
        add_key(&mut c, &mut k, &format!("Key {i}")).await;
    }
    let l = list(&mut c).await;
    assert_eq!(l["keys"].as_array().unwrap().len(), 10);
    assert_eq!(l["addBlocked"], "limit");
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Eleventh" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

// ---------------------------------------------------------------------------
// D16: the signature counter
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_counter_that_goes_back_pauses_the_key() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    // A copy of the key answers with the counter already seen.
    let mut q = s.client();
    let options = passkey_begin(&mut q).await;
    let copy = a.answer(options["challenge"].as_str().unwrap(), a.count);
    refused(&passkey_finish(&mut q, &copy).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "counter_regressed"
    );
    assert!(actions(&s).contains(&"passkey.counter_regressed".to_owned()));
    // Paused: kept, Remove only; its sessions ended; two-step stays on.
    let l = list(&mut c).await;
    assert_eq!(l["keys"][0]["state"], "paused");
    assert_eq!(l["twoStepOn"], true);
    assert_eq!(
        p.get("/api/v1/account/passkeys").await.status,
        StatusCode::UNAUTHORIZED
    );
    // Even the real key with a higher counter is refused now.
    let mut r2 = s.client();
    refused(&passkey_sign_in(&mut r2, &mut a).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "paused"
    );

    // A key that always reports 0 is never flagged.
    let s = server();
    let _ = s.set_up().await;
    let (_c, a, _) = person_with_passkey(&s, USER).await;
    for _ in 0..2 {
        let mut p = s.client();
        let options = passkey_begin(&mut p).await;
        let answer = a.answer(options["challenge"].as_str().unwrap(), 0);
        assert_eq!(passkey_finish(&mut p, &answer).await.status, StatusCode::OK);
    }
}

// ---------------------------------------------------------------------------
// D28, B1: after a password change
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keys_can_be_reviewed_right_after_a_password_change() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut b = Authn::new();
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    add_key(&mut c, &mut b, "Unknown").await;
    let b_id = list(&mut c).await["keys"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Not a session opened by a password change.
    let r = c
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "remove": [b_id] }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");

    // B1: a passkey session that changes the password keeps its steps.
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    s.clock.advance(5);
    let r = p
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": USER_PASSWORD, "newPassword": "Changed-Pa55phrase-Fern" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut p, &r);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE first_step = 'passkey' AND passkey_id IS NOT NULL"
        ),
        1
    );
    let r = p
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "remove": ["no-such-key"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = p
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "remove": [b_id] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json(), json!({ "kept": 1, "removed": 1 }));
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_reason = 'password_changed'"
        ),
        1
    );
    // After 15 minutes it is no longer offered.
    s.clock.advance(15 * 60 + 1);
    let r = p
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "removeAll": true }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");
    assert!(actions(&s).contains(&"passkey.password_change_review".to_owned()));
}

// ---------------------------------------------------------------------------
// Other people's keys and challenges
// ---------------------------------------------------------------------------

#[tokio::test]
async fn other_peoples_keys_and_challenges_are_out_of_reach() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let (mut d, mut b, _) = person_with_passkey(&s, OTHER).await;
    let theirs = list(&mut d).await["keys"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        c.put(
            &format!("/api/v1/account/passkeys/{theirs}"),
            &json!({ "name": "Mine" })
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    assert_eq!(
        c.post(
            &format!("/api/v1/account/passkeys/{theirs}/remove"),
            &json!({})
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    // Replacing someone else's key is "no such key".
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "X", "replaces": theirs }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // A registration challenge of one session cannot finish in another
    // person's session, even with the browser cookie.
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let options = register_begin(&mut c, "Mine").await;
    let mut k = Authn::new();
    let cred = k.create(&options, true, false);
    d.cookies
        .insert(CHALLENGE_COOKIE.into(), c.cookies[CHALLENGE_COOKIE].clone());
    let r = d
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": cred }),
        )
        .await;
    assert_eq!(r.code(), "challenge_expired");
    // A Confirm It Is You challenge of one person cannot confirm another.
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    let answer = b.get(&r.json());
    d.cookies
        .insert(CHALLENGE_COOKIE.into(), c.cookies[CHALLENGE_COOKIE].clone());
    let r = d
        .post(
            "/api/v1/account/confirm/passkey/finish",
            &json!({ "credential": answer }),
        )
        .await;
    assert_eq!(r.code(), "challenge_expired");
    // A pending sign-in's challenge belongs to that pending sign-in.
    let mut p1 = s.client();
    let r = p1.login(USER, USER_PASSWORD).await;
    keep_csrf(&mut p1, &r);
    let mut p2 = s.client();
    let r = p2.login(OTHER, USER_PASSWORD).await;
    keep_csrf(&mut p2, &r);
    let r = p1
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    let answer = b.get(&r.json());
    p2.cookies.insert(
        CHALLENGE_COOKIE.into(),
        p1.cookies[CHALLENGE_COOKIE].clone(),
    );
    let r = p2
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": answer }),
        )
        .await;
    assert_eq!(r.code(), "challenge_expired");
    // Ordinary people do not reach the administrator's passkey routes.
    assert_eq!(
        c.get("/api/v1/admin/passkeys").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        c.get(&format!("/api/v1/admin/people/{USER_ID}/passkeys"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

// ---------------------------------------------------------------------------
// D10, D11, D13, D30: what a session may add
// ---------------------------------------------------------------------------

/// A Mail Account session adds second-step keys only, which never sign in;
/// a single sign-on session without two-step cannot add one yet.
#[tokio::test]
async fn mail_account_and_single_sign_on_sessions_add_second_step_keys() {
    let s = server();
    let _ = s.set_up().await;
    let mut m = injected_session(
        &s,
        "mailbox@example.com",
        "mailbox_login",
        "mailbox_password",
    )
    .await;
    let l = list(&mut m).await;
    assert_eq!(l["addUse"], "second_step");
    assert_eq!(l["addBlocked"], Value::Null);
    let options = register_begin(&mut m, "Mail Key").await;
    assert_eq!(
        options["authenticatorSelection"]["residentKey"],
        "discouraged"
    );
    let mut a = Authn::new();
    let r = m
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": a.create(&options, true, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["key"]["use"], "second_step");
    // Even with "discoverable" from the browser the label follows the use.
    assert_eq!(r.json()["key"]["label"], "security_key");
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE key_use = 'second_step' AND root_method IS NULL
              AND added_by_method = 'mailbox_login'"
        ),
        1
    );
    let mut p = s.client();
    refused(&passkey_sign_in(&mut p, &mut a).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "second_step_key"
    );

    let mut sso =
        injected_session(&s, "sso@example.com", "sso:example-sso", "single_sign_on").await;
    let l = list(&mut sso).await;
    assert_eq!(l["addUse"], "second_step");
    assert_eq!(l["addBlocked"], "second_step_never_asked");
}

/// B2: a passkey session is a WeMailIt-password session for Link Your
/// Mailbox (it passes the session check; the domain check comes next).
#[tokio::test]
async fn a_passkey_session_may_link_a_mailbox() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    assert_eq!(confirm_key(&mut p, &mut a).await.status, StatusCode::OK);
    let body = json!({ "email": "someone@elsewhere.net", "password": "Mailbox-Pa55" });
    let r = p.post("/api/v1/account/mailbox", &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        r.json()["fields"][0]["code"],
        "domain_not_allowed",
        "{}",
        r.body
    );
    // A Mail Account session is refused at the session check.
    let mut m = injected_session(
        &s,
        "mailbox@example.com",
        "mailbox_login",
        "mailbox_password",
    )
    .await;
    let r = m.post("/api/v1/account/mailbox", &body).await;
    assert_eq!(r.code(), "forbidden", "{}", r.body);
}

// ---------------------------------------------------------------------------
// D19, D20: administration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn administrators_see_counts_change_switches_reset_and_remove() {
    let s = server();
    let mut admin = s.set_up().await;
    let (mut c, _a, _) = person_with_passkey(&s, USER).await;
    let (_d, _b, _) = person_with_passkey(&s, OTHER).await;
    let v = admin.get("/api/v1/admin/passkeys").await.json();
    assert_eq!(v["available"], true);
    assert_eq!(v["rpId"], RP_ID);
    assert_eq!(v["signIn"], true);
    assert_eq!(v["secondStep"], true);
    assert_eq!(v["peopleWithKeys"], 2);
    assert_eq!(v["keys"], 2);
    assert_eq!(v["keysOnlyPeople"], 2);
    assert_eq!(v["keysOnlyWithoutCodes"], 0);
    assert_eq!(v["oldAddressKeys"], 0);
    let people = admin.get("/api/v1/admin/two-step").await.json();
    let user = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == USER)
        .unwrap()
        .clone();
    assert_eq!(user["passkeys"], 1);
    // The People table's "Passkey" tag: a sign-in key, not removed (view 6).
    let listed = admin.get("/api/v1/admin/people").await.json();
    let tag = |email: &str| {
        listed["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["email"] == email)
            .unwrap()["passkey"]
            .clone()
    };
    assert_eq!(tag(USER), true);
    assert_eq!(tag(ADMIN_EMAIL), false);

    // Turning keys as a second step off while people rely on them only.
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": true, "secondStep": false }),
        )
        .await;
    assert_eq!(r.field_errors(), vec!["acknowledgeKeysOnly"]);
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": true, "secondStep": false, "acknowledgeKeysOnly": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["secondStep"], false);
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": true, "secondStep": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // One person's keys, with Remove For A Person (reason needed).
    let path = format!("/api/v1/admin/people/{USER_ID}/passkeys");
    let keys = admin.get(&path).await.json();
    let key_id = keys["keys"][0]["id"].as_str().unwrap().to_owned();
    assert!(!keys.to_string().contains("publicKey"));
    let remove = format!("{path}/{key_id}/remove");
    let r = admin.post(&remove, &json!({ "reason": "" })).await;
    assert_eq!(r.field_errors(), vec!["reason"]);
    let r = admin
        .post(&remove, &json!({ "reason": "Lost laptop" }))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let keys = admin.get(&path).await.json();
    assert_eq!(keys["keys"][0]["state"], "removed");
    assert_eq!(keys["keys"][0]["removedBy"], ADMIN_EMAIL);
    assert_eq!(keys["keys"][0]["removedReason"], "Lost laptop");
    assert_eq!(list(&mut c).await["keys"], json!([]));
    assert_eq!(
        admin
            .post(&remove, &json!({ "reason": "Again" }))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // Reset Two-Step removes every key of the person (D20), marked and kept.
    let r = admin
        .post(
            "/api/v1/admin/two-step/people/u-other-example-com/reset",
            &json!({ "reason": "Lost everything" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_reason = 'two_step_reset'"
        ),
        1
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM passkeys"), 2);
    let v = admin.get("/api/v1/admin/passkeys").await.json();
    assert_eq!(v["keys"], 0);
    assert_eq!(
        admin
            .get("/api/v1/admin/people/nobody/passkeys")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

/// passkeysweb-sec L1: the recovery sign-in cannot rename or remove its own
/// keys or change the switches, even after Confirm It Is You ("Not from the
/// recovery sign-in"). Reading and removing another person's keys are allowed
/// since "admins can recover everything" (2026-12-05): see
/// `an_administrator_can_remove_a_persons_key_from_the_recovery_sign_in`.
#[tokio::test]
async fn the_recovery_sign_in_cannot_change_keys_or_switches() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, _a, _) = person_with_passkey(&s, USER).await;
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut r_client, &r);
    // A fresh proof, so the refusal is the recovery rule, not a missing proof.
    r_client.confirm_password(ADMIN_PASSWORD).await;
    let forbidden = |r: &Res, what: &str| {
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{what}: {}",
            r.body
        );
    };
    let r = r_client
        .put("/api/v1/account/passkeys/k-any", &json!({ "name": "New" }))
        .await;
    forbidden(&r, "rename");
    let r = r_client
        .post("/api/v1/account/passkeys/k-any/remove", &json!({}))
        .await;
    forbidden(&r, "remove");
    let r = r_client
        .put("/api/v1/admin/passkeys", &json!({ "signIn": false }))
        .await;
    forbidden(&r, "switches");
    // passkeysweb-sec-recheck: adding, the review after a password change and
    // Turn Off with `alsoRemovePasskeys` are refused too. (Reset of another
    // person's two-step is allowed since the owner's decision of 2026-12-05:
    // see `an_administrator_can_reset_two_step_from_the_recovery_sign_in`.)
    let r = r_client
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Key" }),
        )
        .await;
    forbidden(&r, "register begin");
    let r = r_client
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "removeAll": true }),
        )
        .await;
    forbidden(&r, "password-change review");
    let r = r_client
        .post(
            "/api/v1/account/two-step/disable",
            &json!({ "alsoRemovePasskeys": true }),
        )
        .await;
    forbidden(&r, "turn off with alsoRemovePasskeys");
    // Nothing changed: the person's key is kept and their two-step stays on.
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        1
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM users WHERE email = 'user@example.com' AND two_step_on"
        ),
        1
    );
    let mut admin = s.client();
    let r = admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        admin.get("/api/v1/admin/passkeys").await.json()["signIn"],
        true
    );

    // A password change from the recovery sign-in still works, but opens no
    // review: the new session carries no marker and the review is refused.
    let r = r_client
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "a brand new password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut r_client, &r);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE password_review_until IS NOT NULL"
        ),
        0
    );
    let r = r_client
        .post(
            "/api/v1/account/passkeys/password-change-review",
            &json!({ "remove": [] }),
        )
        .await;
    forbidden(&r, "review after a recovery password change");
}

/// "Admins can recover everything" (owner's decision, 2026-12-05): an
/// administrator on the recovery sign-in can read another person's keys and
/// remove one (Remove For A Person). Still a fresh proof, never their own keys
/// from there, audited with `fromRecoverySignIn`; not for someone who is not an
/// administrator. Their own keys and the switches stay refused.
#[tokio::test]
async fn an_administrator_can_remove_a_persons_key_from_the_recovery_sign_in() {
    let s = server();
    let mut admin = s.set_up().await;
    let (_user, _a, _) = person_with_passkey(&s, USER).await;
    let path = format!("/api/v1/admin/people/{USER_ID}/passkeys");

    // Someone who is not an administrator: refused, reading and removing.
    s.add_user(OTHER, USER_PASSWORD).await;
    let mut other = signed_in(&s, OTHER).await;
    other.confirm_password(USER_PASSWORD).await;
    assert_eq!(other.get(&path).await.status, StatusCode::FORBIDDEN);
    let key_id = admin.get(&path).await.json()["keys"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let remove = format!("{path}/{key_id}/remove");
    let r = other.post(&remove, &json!({ "reason": "x" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );

    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery", "{}", r.body);
    keep_csrf(&mut r_client, &r);

    // The person's keys can be read from the recovery sign-in.
    let r = r_client.get(&path).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["keys"][0]["id"], key_id.as_str());

    // Still needs a fresh Confirm It Is You.
    let r = r_client.post(&remove, &json!({ "reason": "Lost" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    r_client.confirm_password(ADMIN_PASSWORD).await;

    // Never your own keys from the recovery sign-in.
    let me = r_client.get("/api/v1/auth/session").await.json()["user"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = r_client
        .post(
            &format!("/api/v1/admin/people/{me}/passkeys/k-any/remove"),
            &json!({ "reason": "x" }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );

    // The removal itself.
    let r = r_client.post(&remove, &json!({ "reason": "Lost" })).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        0
    );
    let rows: Vec<(String, String)> = s.dir.sql(|c| {
        c.query_map(
            "SELECT actor, details FROM audit_log \
             WHERE action = 'passkey.removed_by_administrator' ORDER BY id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    });
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, ADMIN_EMAIL);
    let details: Value = serde_json::from_str(&rows[0].1).unwrap();
    assert_eq!(details["target"], USER);
    assert_eq!(details["targetId"], USER_ID);
    assert_eq!(details["keyId"], key_id.as_str());
    assert_eq!(details["fromRecoverySignIn"], true);

    // Nothing else opened up: own keys and the switches stay refused.
    let r = r_client
        .post("/api/v1/account/passkeys/k-any/remove", &json!({}))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    let r = r_client
        .put("/api/v1/admin/passkeys", &json!({ "signIn": false }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
}

/// A normal session's Remove For A Person records `fromRecoverySignIn: false`.
#[tokio::test]
async fn remove_for_a_person_from_a_normal_session_records_no_recovery() {
    let s = server();
    let mut admin = s.set_up().await;
    let (_user, _a, _) = person_with_passkey(&s, USER).await;
    let path = format!("/api/v1/admin/people/{USER_ID}/passkeys");
    let key_id = admin.get(&path).await.json()["keys"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .post(
            &format!("{path}/{key_id}/remove"),
            &json!({ "reason": "x" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let details: String = s.dir.sql(|c| {
        c.query_row(
            "SELECT details FROM audit_log WHERE action = 'passkey.removed_by_administrator'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    let details: Value = serde_json::from_str(&details).unwrap();
    assert_eq!(details["fromRecoverySignIn"], false);
}

/// passkeysweb-sec-recheck: the recovery sign-in can still set up a new
/// second step (the authenticator app) for its own account.
#[tokio::test]
async fn the_recovery_sign_in_can_still_set_up_a_second_step() {
    let s = server();
    let _ = s.set_up().await;
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut r_client, &r);
    r_client.confirm_password(ADMIN_PASSWORD).await;
    let r = r_client
        .post("/api/v1/account/two-step/setup", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = r_client
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": common::totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["recoveryCodes"].as_array().unwrap().len(), 10);
    // Turning it off again (without removing passkeys) is not refused either.
    let r = r_client
        .post("/api/v1/account/two-step/disable", &json!({}))
        .await;
    assert_ne!(r.code(), "forbidden", "{}", r.body);
}

/// Owner's decision (2026-12-05): "An admin should always be able to recover a
/// user account". An administrator on the recovery sign-in can Reset another
/// person's two-step verification: still with a fresh proof, never their own,
/// and audited with who did it and that the recovery sign-in was used. A
/// recovery sign-in of someone who is not an administrator is still refused.
#[tokio::test]
async fn an_administrator_can_reset_two_step_from_the_recovery_sign_in() {
    let s = server();
    let _ = s.set_up().await;
    let (mut user, _a, _) = person_with_passkey(&s, USER).await;
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery", "{}", r.body);
    keep_csrf(&mut r_client, &r);
    let reset = format!("/api/v1/admin/two-step/people/{USER_ID}/reset");

    // Still needs a fresh Confirm It Is You.
    let r = r_client
        .post(&reset, &json!({ "reason": "Lost phone" }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    r_client.confirm_password(ADMIN_PASSWORD).await;

    // Never your own, from the recovery sign-in either.
    let people = r_client.get("/api/v1/admin/two-step").await.json()["people"].clone();
    let me = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["you"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = r_client
        .post(
            &format!("/api/v1/admin/two-step/people/{me}/reset"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );

    // The reset itself: two-step off, every key marked removed, signed out.
    let r = r_client
        .post(&reset, &json!({ "reason": "Lost phone" }))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        0
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_reason = 'two_step_reset'"
        ),
        1
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM users WHERE email = 'user@example.com' AND two_step_on"
        ),
        0
    );
    assert_eq!(
        user.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Audited: who did it, whom, the reason, and that it came from the
    // recovery sign-in.
    let rows: Vec<(String, String)> = s.dir.sql(|c| {
        c.query_map(
            "SELECT actor, details FROM audit_log WHERE action = 'two_step.reset' ORDER BY id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    });
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, ADMIN_EMAIL);
    let details: Value = serde_json::from_str(&rows[0].1).unwrap();
    assert_eq!(details["target"], USER);
    assert_eq!(details["targetId"], USER_ID);
    assert_eq!(details["reason"], "Lost phone");
    assert_eq!(details["fromRecoverySignIn"], true);
    assert_eq!(details["passkeysRemoved"], 1);

    // Nothing else opened up: the recovery sign-in still cannot change the
    // passkey switches or open mail.
    let r = r_client
        .put("/api/v1/admin/passkeys", &json!({ "signIn": false }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    let r = r_client.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Someone who is not an administrator cannot get the recovery sign-in;
    // and a recovery session of theirs (made directly here) is refused.
    let mut u_rec = s.client();
    let r = u_rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": USER, "password": USER_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let token = "r".repeat(43);
    let hash = wemailit_server::crypto::hash_token(&token);
    let now = s.clock.now();
    s.state
        .db()
        .call(move |c| {
            let id = wemailit_server::store::user_by_public_id(c, USER_ID)?
                .expect("the person")
                .id;
            wemailit_server::store::insert_session(
                c,
                &wemailit_server::store::NewSession {
                    token_hash: &hash,
                    public_id: "s-user-recovery",
                    user_id: id,
                    kind: wemailit_server::store::SessionKind::Recovery,
                    idle_timeout: 900,
                    expires_at: now + 3600,
                    client_ip: None,
                    method: wemailit_server::store::SESSION_METHOD_RECOVERY,
                    second_step: wemailit_server::store::SecondStep::None,
                    first_step: "password",
                    passkey_id: None,
                    label: "Test",
                    verified_endpoint: None,
                },
                now,
            )?;
            wemailit_server::store::set_session_confirmed_until(c, &hash, now + 300)
        })
        .await
        .unwrap();
    u_rec.cookies.insert(SESSION.into(), token);
    let r = u_rec.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery", "{}", r.body);
    keep_csrf(&mut u_rec, &r);
    let r = u_rec
        .post(
            &format!("/api/v1/admin/two-step/people/{me}/reset"),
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
        count(
            &s,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'two_step.reset'"
        ),
        1
    );
}

/// passkeysweb-sec L5: a switch left out keeps its stored value, so an old
/// copy of the other switch cannot turn it back.
#[tokio::test]
async fn a_switch_left_out_keeps_its_stored_value() {
    let s = server();
    let mut admin = s.set_up().await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    // Neither switch: nothing changes and no audit entry is written.
    let updated = |s: &TestServer| {
        actions(s)
            .iter()
            .filter(|a| *a == "settings.passkeys.updated")
            .count()
    };
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "acknowledgeKeysOnly": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(updated(&s), 0);
    let r = admin
        .put("/api/v1/admin/passkeys", &json!({ "signIn": false }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signIn"], false);
    assert_eq!(r.json()["secondStep"], true);
    assert_eq!(updated(&s), 1);
    let r = admin
        .put("/api/v1/admin/passkeys", &json!({ "secondStep": false }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signIn"], false, "not turned back on");
    assert_eq!(r.json()["secondStep"], false);
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": true, "secondStep": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signIn"], true);
    assert_eq!(r.json()["secondStep"], true);
}

/// A changed public address (D4): keys made for the old one are kept, shown
/// with Remove only, and their sessions end at start.
#[tokio::test]
async fn keys_of_an_old_address_are_kept_and_their_sessions_end() {
    let s = server();
    let _ = s.set_up().await;
    let (c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    drop(p);
    drop(c);
    let dir = s.into_dir();
    let s = TestServer::builder()
        .public_origin("https://mail.example.org")
        .dir(dir)
        .build();
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE passkey_id IS NOT NULL"
        ),
        0
    );
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        1
    );
    let mut admin = s.client();
    let r = admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = admin.get("/api/v1/admin/passkeys").await.json();
    assert_eq!(v["oldAddressKeys"], 1);
    assert_eq!(v["rpId"], "mail.example.org");
    let mut u = s.client();
    let r = u.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(r.json()["securityKeyOffered"], false, "no usable key here");
    // No Usable Key (D9): two-step stays on, no app, so only a recovery code.
    assert_eq!(r.json()["codeOffered"], true);
    assert_eq!(r.json()["appOffered"], false);
}

// ---------------------------------------------------------------------------
// D25: no passkey route with a device token
// ---------------------------------------------------------------------------

#[tokio::test]
async fn device_tokens_reach_no_passkey_route() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, _a, _) = person_with_passkey(&s, USER).await;
    // Link a desktop app for the person.
    let mut app = s.client();
    app.ip = "198.51.100.7:50000".parse().unwrap();
    let r = app
        .post(
            "/api/v1/device-links",
            &json!({ "deviceName": "LAPTOP", "platform": "Windows 11", "appVersion": "0.9.0" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let req = r.json();
    let id = req["requestId"].as_str().unwrap();
    let r = c
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &json!({ "code": req["code"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = app
        .post(
            &format!("/api/v1/device-links/{id}/poll"),
            &json!({ "pollToken": req["pollToken"] }),
        )
        .await;
    let token = r.json()["deviceToken"].as_str().unwrap().to_owned();
    let auth = format!("Bearer {token}");
    let (_, table) = wemailit_server::api::routes(&s.state);
    for r in table
        .iter()
        .filter(|r| r.path.contains("passkey") || r.path.contains("security-key"))
        .filter(|r| r.access != wemailit_server::api::Access::Public)
    {
        let path = common::concrete(r.path, "x");
        let body = (r.method != Method::GET).then(|| json!({}));
        let mut d = s.client();
        let res = d
            .send(
                r.method.clone(),
                &path,
                body.as_ref(),
                &[("authorization", auth.as_str())],
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{} {path}", r.method);
    }
}

// ---------------------------------------------------------------------------
// Fix pass after the security review (M1, M2, L1 to L9, test gaps)
// ---------------------------------------------------------------------------

const NEW_PASSWORD: &str = "Changed-Pa55phrase-Fern";

/// Another session of an existing person, as if signed in with `method`.
/// `fill` makes the 43-character token (one character repeated).
async fn session_of<'a>(
    s: &'a TestServer,
    email: &'static str,
    method: &'static str,
    first_step: &'static str,
    fill: &'static str,
) -> Client<'a> {
    let token = fill.repeat(43);
    let hash = wemailit_server::crypto::hash_token(&token);
    let now = s.clock.now();
    s.state
        .db()
        .call(move |c| {
            let id: i64 = c.query_row(
                "SELECT id FROM users WHERE email = ?1",
                wemailit_sql::params![email],
                |r| r.get(0),
            )?;
            wemailit_server::store::insert_session(
                c,
                &wemailit_server::store::NewSession {
                    token_hash: &hash,
                    public_id: &format!("s-{fill}-{id}"),
                    user_id: id,
                    kind: wemailit_server::store::SessionKind::Standard,
                    idle_timeout: 3600,
                    expires_at: now + 36_000,
                    client_ip: None,
                    method,
                    second_step: wemailit_server::store::SecondStep::None,
                    first_step,
                    passkey_id: None,
                    label: "Test",
                    verified_endpoint: None,
                },
                now,
            )
        })
        .await
        .unwrap();
    let mut c = s.client();
    c.cookies.insert(SESSION.into(), token);
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut c, &r);
    c
}

async fn review(c: &mut Client<'_>, body: &Value) -> Res {
    c.post("/api/v1/account/passkeys/password-change-review", body)
        .await
}

async fn change_password(c: &mut Client<'_>) {
    let r = c
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": USER_PASSWORD, "newPassword": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(c, &r);
}

/// The id of the person's key named `name`.
async fn key_id(c: &mut Client<'_>, name: &str) -> String {
    list(c).await["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// M1: only the one session Change Password opened may review the keys, and
/// only once. A passkey, single sign-on, Mailbox Login or second password
/// session opened in the window is refused.
#[tokio::test]
async fn only_the_session_a_password_change_opened_may_review_keys() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    change_password(&mut c).await;
    let remove_all = json!({ "removeAll": true });

    // A passkey sign-in right after the change (the attacker of D28).
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
    assert_eq!(review(&mut p, &remove_all).await.code(), "confirm_required");
    // A single sign-on and a Mailbox Login session opened in the window.
    for (method, first, fill) in [
        ("sso:example-sso", "single_sign_on", "s"),
        ("mailbox_login", "mailbox_password", "m"),
    ] {
        let mut x = session_of(&s, USER, method, first, fill).await;
        let r = review(&mut x, &remove_all).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "confirm_required"),
            "{method}: {}",
            r.body
        );
    }
    // Another password sign-in after the change (with the key as the second
    // step).
    let mut q = s.client();
    let r = q.login(USER, NEW_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut q, &r);
    let r = q
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    let r = q
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    q.csrf = r.json()["session"]["csrfToken"].as_str().map(str::to_owned);
    assert!(q.csrf.is_some(), "{}", r.body);
    assert_eq!(review(&mut q, &remove_all).await.code(), "confirm_required");
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NOT NULL"
        ),
        0,
        "nothing was removed"
    );

    // The session the change opened: once.
    let r = review(&mut c, &json!({ "remove": [] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json(), json!({ "kept": 1, "removed": 0 }));
    assert_eq!(review(&mut c, &remove_all).await.code(), "confirm_required");
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NOT NULL"
        ),
        0
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM sessions WHERE password_review_until IS NOT NULL"
        ),
        0,
        "the marker is used up"
    );
}

/// N2: the review keeps Remove's last-second-step rule; a refused review
/// leaves the marker for a corrected request.
#[tokio::test]
async fn the_review_keeps_the_last_second_step_when_no_codes_are_left() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, _a, _) = person_with_passkey(&s, USER).await;
    sql(
        &s,
        "DELETE FROM recovery_codes WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    change_password(&mut c).await;
    let r = review(&mut c, &json!({ "removeAll": true })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    let r = review(&mut c, &json!({ "remove": [] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        count(&s, "SELECT COUNT(*) FROM passkeys WHERE removed_at IS NULL"),
        1
    );
}

/// M1: a stronger hash written at a password sign-in is not a password
/// change: `changed_at` stays and the new session cannot review keys.
#[tokio::test]
async fn a_stronger_hash_at_sign_in_is_not_a_password_change() {
    use argon2::password_hash::PasswordHasher as _;
    let s = server();
    let _ = s.set_up().await;
    s.add_user(OTHER, USER_PASSWORD).await;
    let old = argon2::Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        argon2::Params::new(8192, 1, 1, Some(32)).unwrap(),
    )
    .hash_password_with_salt(USER_PASSWORD.as_bytes(), &[3u8; 16])
    .unwrap()
    .to_string();
    assert!(!old.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
    s.dir.sql(move |c| {
        c.execute(
            "UPDATE password_credentials SET phc = ?1, changed_at = 1
              WHERE user_id = (SELECT id FROM users WHERE email = 'other@example.com')",
            wemailit_sql::params![old],
        )
        .unwrap();
    });
    let mut c = signed_in(&s, OTHER).await;
    let (phc, changed_at): (String, i64) = s.dir.sql(|c| {
        c.query_row(
            "SELECT phc, changed_at FROM password_credentials
              WHERE user_id = (SELECT id FROM users WHERE email = 'other@example.com')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    });
    assert!(
        phc.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "rehashed"
    );
    assert_eq!(changed_at, 1, "a rehash is not a change");
    assert_eq!(
        review(&mut c, &json!({ "removeAll": true })).await.code(),
        "confirm_required"
    );
}

/// Signs in with the password and `a` as the second step, ticking "trust
/// this browser".
async fn trust_a_browser(s: &TestServer, email: &str, a: &mut Authn) {
    let mut p = s.client();
    let r = p.login(email, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    let r = p
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = p
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn trusted(s: &TestServer) -> i64 {
    count(s, "SELECT COUNT(*) FROM trusted_browsers")
}

/// M2 (D8, D15): removing, replacing, pausing or an administrator removing a
/// key, and turning keys as a second step off, forget the trusted browsers.
#[tokio::test]
async fn taking_a_key_away_forgets_the_trusted_browsers() {
    let s = server();
    let mut admin = s.set_up().await;
    let (mut c, mut a, codes) = person_with_passkey(&s, USER).await;

    // Remove.
    let mut b = Authn::new();
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    add_key(&mut c, &mut b, "Phone").await;
    trust_a_browser(&s, USER, &mut b).await;
    assert_eq!(trusted(&s), 1);
    let b_id = key_id(&mut c, "Phone").await;
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            &format!("/api/v1/account/passkeys/{b_id}/remove"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(trusted(&s), 0, "remove");

    // Replace.
    trust_a_browser(&s, USER, &mut a).await;
    assert_eq!(trusted(&s), 1);
    let a_id = key_id(&mut c, "Laptop").await;
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    let r = c
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "New Laptop", "replaces": a_id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut d = Authn::new();
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": d.create(&r.json(), true, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(trusted(&s), 0, "replace");

    // Paused by the counter rule.
    trust_a_browser(&s, USER, &mut d).await;
    assert_eq!(trusted(&s), 1);
    let mut q = s.client();
    let options = passkey_begin(&mut q).await;
    let copy = d.answer(options["challenge"].as_str().unwrap(), d.count);
    refused(&passkey_finish(&mut q, &copy).await);
    assert_eq!(
        reasons(&s, "auth.passkey_refused").last().unwrap(),
        "counter_regressed"
    );
    assert_eq!(trusted(&s), 0, "counter pause");

    // Removed by an administrator.
    let r = c
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut f = Authn::new();
    add_key(&mut c, &mut f, "Key F").await;
    trust_a_browser(&s, USER, &mut f).await;
    assert_eq!(trusted(&s), 1);
    let f_id = key_id(&mut c, "Key F").await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .post(
            &format!("/api/v1/admin/people/{USER_ID}/passkeys/{f_id}/remove"),
            &json!({ "reason": "Lost" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(trusted(&s), 0, "administrator remove");

    // Keys as a second step turned off.
    let r = c
        .post("/api/v1/account/confirm", &json!({ "code": codes[1] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut g = Authn::new();
    add_key(&mut c, &mut g, "Key G").await;
    trust_a_browser(&s, USER, &mut g).await;
    assert_eq!(trusted(&s), 1);
    let r = admin
        .put(
            "/api/v1/admin/passkeys",
            &json!({ "signIn": true, "secondStep": false, "acknowledgeKeysOnly": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(trusted(&s), 0, "keys as a second step off");
    let audit: Vec<String> = s.dir.sql(|c| {
        c.query_map(
            "SELECT details FROM audit_log WHERE action IN
               ('passkey.removed', 'passkey.added', 'passkey.counter_regressed',
                'passkey.removed_by_administrator', 'settings.passkeys.updated')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(audit
        .iter()
        .any(|d| d.contains("\"trustedBrowsersForgotten\":1")));
}

/// L1 (D29): one proof starts exactly one registration, even when two
/// requests are sent together.
#[tokio::test]
async fn one_proof_starts_exactly_one_registration_even_when_sent_together() {
    let s = server();
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    for _ in 0..3 {
        assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
        let mut c2 = s.client();
        c2.cookies = c.cookies.clone();
        c2.csrf = c.csrf.clone();
        let body = json!({ "name": "Twin" });
        let (r1, r2) = tokio::join!(
            c.post("/api/v1/account/passkeys/register/begin", &body),
            c2.post("/api/v1/account/passkeys/register/begin", &body),
        );
        let ok = [&r1, &r2]
            .iter()
            .filter(|r| r.status == StatusCode::OK)
            .count();
        assert_eq!(ok, 1, "{} / {}", r1.body, r2.body);
        let other = if r1.status == StatusCode::OK {
            &r2
        } else {
            &r1
        };
        assert_eq!(other.code(), "confirm_required");
    }
}

/// L2 and L4: no key is stored when the session ended, or the switch went
/// off, while the answer was on its way.
#[tokio::test]
async fn no_key_is_added_when_the_session_or_the_switch_went_away() {
    let s = server();
    let _ = s.set_up().await;
    // The session ends between begin and finish.
    s.add_user(USER, USER_PASSWORD).await;
    let mut c = signed_in(&s, USER).await;
    c.confirm_password(USER_PASSWORD).await;
    let options = register_begin(&mut c, "Laptop").await;
    sql(&s, "DELETE FROM sessions");
    let mut a = Authn::new();
    let r = c
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": a.create(&options, true, false) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM passkeys"), 0);

    // Keys as a second step turned off between begin and finish: a Mail
    // Account session's second-step key is not stored.
    let mut m = injected_session(&s, "mail@example.com", "mailbox_login", "mailbox_password").await;
    let options = register_begin(&mut m, "Blue Key").await;
    sql(
        &s,
        "UPDATE two_step_settings SET security_keys_second_step = FALSE",
    );
    let mut b = Authn::new();
    let r = m
        .post(
            "/api/v1/account/passkeys/register/finish",
            &json!({ "credential": b.create(&options, false, false) }),
        )
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
    assert_eq!(count(&s, "SELECT COUNT(*) FROM passkeys"), 0);
}

/// L4: while Security Keys As A Second Step is off, a key that could be used
/// for nothing is not added; the list says so. Sign-in keys of a person whose
/// two-step verification is on may still be added, and `signInAllowed` tells
/// the screens whether such a key signs in.
#[tokio::test]
async fn keys_that_could_be_used_for_nothing_are_not_added() {
    let s = server();
    let _ = s.set_up().await;
    let (mut on, _a, _) = person_with_passkey(&s, USER).await;
    sql(
        &s,
        "UPDATE two_step_settings SET security_keys_second_step = FALSE",
    );
    // A Mail Account session adds second-step keys: refused.
    let mut m = injected_session(&s, "mail@example.com", "mailbox_login", "mailbox_password").await;
    let l = list(&mut m).await;
    assert_eq!(l["addUse"], "second_step");
    assert_eq!(l["addBlocked"], "unavailable");
    let r = m
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Blue Key" }),
        )
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
    // A password session of a person whose two-step is off: the first key
    // would turn it on with a second step that cannot be used. Refused.
    s.add_user(OTHER, USER_PASSWORD).await;
    let mut o = signed_in(&s, OTHER).await;
    assert_eq!(list(&mut o).await["addBlocked"], "unavailable");
    o.confirm_password(USER_PASSWORD).await;
    let r = o
        .post(
            "/api/v1/account/passkeys/register/begin",
            &json!({ "name": "Laptop" }),
        )
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
    // Two-step already on: a sign-in key may still be added.
    let l = list(&mut on).await;
    assert_eq!(l["addBlocked"], Value::Null);
    assert_eq!(l["signInAllowed"], true);
    assert_eq!(l["secondStepAllowed"], false);
    // The open point of the builder, settled: with passkey sign-in off a
    // sign-in key may still be added, and the list says it does not sign in
    // now.
    sql(
        &s,
        "UPDATE two_step_settings SET security_keys_second_step = TRUE, passkey_sign_in = FALSE",
    );
    let l = list(&mut on).await;
    assert_eq!(l["addUse"], "sign_in");
    assert_eq!(l["addBlocked"], Value::Null);
    assert_eq!(l["signInAllowed"], false);
}

/// L3: for a person whose second step is keys only, a wrong recovery code at
/// Confirm It Is You counts against the code lock.
#[tokio::test]
async fn wrong_recovery_codes_at_confirm_count_for_keys_only_people() {
    let policies = Policies {
        two_step_codes: BackoffPolicy {
            free_failures: 2,
            base: 600,
            max: 600,
            forget_after: 3600,
        },
        ..Policies::default()
    };
    let s = server_with(&policies);
    let _ = s.set_up().await;
    let (mut c, _a, codes) = person_with_passkey(&s, USER).await;
    let wrong: String = codes[0].chars().rev().collect();
    for _ in 0..2 {
        let r = c
            .post("/api/v1/account/confirm", &json!({ "code": wrong }))
            .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid_code"),
            "{}",
            r.body
        );
    }
    let r = c
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

/// L5: two-step verification on with no recovery codes (the page that was to
/// show them was closed) asks for new codes at the next key sign-in, as
/// often as needed, instead of opening a session.
#[tokio::test]
async fn sign_ins_ask_for_codes_while_none_exist() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    sql(
        &s,
        "DELETE FROM recovery_codes WHERE user_id = (SELECT id FROM users WHERE email = 'user@example.com')",
    );
    // A passkey sign-in: stage `codes`, every time until they are saved.
    for _ in 0..2 {
        let mut p = s.client();
        let r = passkey_sign_in(&mut p, &mut a).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
        assert_eq!(r.json()["stage"], "codes");
        assert_eq!(r.json()["codesReason"], "none_left");
        assert!(!p.cookies.contains_key(SESSION));
    }
    // Password, then the key: stage `codes` as well.
    let mut q = s.client();
    let r = q.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut q, &r);
    let r = q
        .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
        .await;
    let r = q
        .post(
            "/api/v1/auth/two-step/security-key/finish",
            &json!({ "credential": a.get(&r.json()) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"], Value::Null);
    assert_eq!(
        q.get("/api/v1/auth/two-step").await.json()["stage"],
        "codes"
    );
    let r = q
        .post("/api/v1/auth/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.json()["codes"].as_array().unwrap().len(), 10);
    let r = q
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // With codes again, a passkey sign-in opens the session at once.
    let mut p = s.client();
    assert_eq!(passkey_sign_in(&mut p, &mut a).await.status, StatusCode::OK);
}

/// L6: the challenge cookie is sent again with a fresh lifetime at every
/// begin, so an answer to a challenge fetched later still finds it.
#[tokio::test]
async fn the_challenge_cookie_lives_as_long_as_the_newest_challenge() {
    let s = server();
    let _ = s.set_up().await;
    let (_c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut p = s.client();
    let r = p.post("/api/v1/auth/passkey/begin", &json!({})).await;
    let first = p.cookies[CHALLENGE_COOKIE].clone();
    assert!(set_cookie_of(&r, CHALLENGE_COOKIE).contains("Max-Age=300"));
    s.clock.advance(240);
    let r = p.post("/api/v1/auth/passkey/begin", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let again = set_cookie_of(&r, CHALLENGE_COOKIE);
    assert!(again.contains("Max-Age=300"), "{again}");
    assert!(again.contains(&first), "the same browser token, renewed");
    let options = r.json();
    s.clock.advance(240);
    assert_eq!(
        passkey_finish(&mut p, &a.get(&options)).await.status,
        StatusCode::OK
    );
}

fn set_cookie_of(r: &Res, name: &str) -> String {
    r.headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .find(|v| v.starts_with(&format!("{name}=")))
        .unwrap_or_default()
}

/// Removed, paused, old-address keys, and keys while Security Keys As A
/// Second Step is off, are refused at the second step and at Confirm It Is
/// You, with the reason in the audit log only.
#[tokio::test]
async fn unusable_keys_are_refused_at_the_second_step_and_at_confirm() {
    let policies = Policies {
        two_step_codes: BackoffPolicy {
            free_failures: 50,
            base: 30,
            max: 60,
            forget_after: 3600,
        },
        ..Policies::default()
    };
    let s = server_with(&policies);
    let _ = s.set_up().await;
    let (mut c, mut a, _) = person_with_passkey(&s, USER).await;
    let mut b = Authn::new();
    assert_eq!(confirm_key(&mut c, &mut a).await.status, StatusCode::OK);
    add_key(&mut c, &mut b, "Phone").await;
    let breaks: [(&'static str, &'static str, &'static str); 4] = [
        (
            "UPDATE passkeys SET removed_at = 1, removed_by = 'test', removed_reason = 'removed' WHERE name = 'Phone'",
            "UPDATE passkeys SET removed_at = NULL, removed_by = NULL, removed_reason = NULL WHERE name = 'Phone'",
            "removed",
        ),
        (
            "UPDATE passkeys SET paused = 'counter', paused_at = 1 WHERE name = 'Phone'",
            "UPDATE passkeys SET paused = NULL, paused_at = NULL WHERE name = 'Phone'",
            "paused",
        ),
        (
            "UPDATE passkeys SET rp_id = 'old.example.com' WHERE name = 'Phone'",
            "UPDATE passkeys SET rp_id = 'webmail.example.com' WHERE name = 'Phone'",
            "old_address",
        ),
        (
            "UPDATE two_step_settings SET security_keys_second_step = FALSE",
            "UPDATE two_step_settings SET security_keys_second_step = TRUE",
            "security_keys_off",
        ),
    ];
    // At the second step: the challenge is given while the key works, then
    // the key stops working before the answer.
    let mut p = s.client();
    let r = p.login(USER, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut p, &r);
    for (break_it, mend_it, reason) in breaks {
        let r = p
            .post("/api/v1/auth/two-step/security-key/begin", &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        sql(&s, break_it);
        let r = p
            .post(
                "/api/v1/auth/two-step/security-key/finish",
                &json!({ "credential": b.get(&r.json()) }),
            )
            .await;
        assert_eq!(r.code(), "key_refused", "{reason}: {}", r.body);
        assert_eq!(reasons(&s, "passkey.refused").last().unwrap(), reason);
        sql(&s, mend_it);
    }
    assert!(!p.cookies.contains_key(SESSION));
    // At Confirm It Is You.
    for (break_it, mend_it, reason) in breaks {
        let r = c
            .post("/api/v1/account/confirm/passkey/begin", &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        sql(&s, break_it);
        let r = c
            .post(
                "/api/v1/account/confirm/passkey/finish",
                &json!({ "credential": b.get(&r.json()) }),
            )
            .await;
        assert_eq!(r.code(), "key_refused", "{reason}: {}", r.body);
        assert_eq!(reasons(&s, "passkey.refused").last().unwrap(), reason);
        sql(&s, mend_it);
    }
    // While broken, begin offers only the usable key, or none.
    sql(&s, breaks[0].0);
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.json()["allowCredentials"].as_array().unwrap().len(), 1);
    sql(&s, breaks[3].0);
    let r = c
        .post("/api/v1/account/confirm/passkey/begin", &json!({}))
        .await;
    assert_eq!(r.code(), "passkeys_unavailable");
}
