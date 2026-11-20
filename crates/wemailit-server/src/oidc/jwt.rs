//! ID token validation: JWS signature against the provider's keys (JWKS), and
//! the claims.
//!
//! - Algorithms: `RS256`, `RS384`, `RS512`, `PS256`, `ES256`, `ES384` (RSA keys of
//!   at least 2048 bits). `none`, every `HS*` algorithm and anything else are
//!   refused, as is a header with `crit`.
//! - The key is chosen by `kid`; without a `kid` every key of the right type is
//!   tried. A key's own `alg` and `use` must fit when present.
//! - Claims: `iss` exactly the issuer of the discovery document, `aud` containing
//!   the client id (`azp`, when present or when there are several audiences, must
//!   be the client id), `exp`, `iat` and `nbf` with [`LEEWAY`], `nonce` exactly the
//!   one sent, and a `sub` of 1 to 255 characters.

use base64::Engine as _;
use ring::signature::{self, RsaPublicKeyComponents, UnparsedPublicKey};
use serde_json::{Map, Value};

/// Clock leeway for `exp`, `iat` and `nbf`, in seconds.
pub const LEEWAY: i64 = 60;
/// Longest ID token accepted.
pub const MAX_TOKEN_BYTES: usize = 16 * 1024;
/// Most keys read from a key set.
pub const MAX_KEYS: usize = 32;

/// Why an ID token was refused (server log and audit reason only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    /// Not three base64url parts of JSON.
    Malformed,
    /// An algorithm that is not allowed (`none`, `HS256`, …) or `crit`.
    Algorithm,
    /// No key with this `kid` (the caller may refresh the key set once).
    UnknownKey,
    /// The signature does not verify.
    Signature,
    /// `iss` is not the issuer.
    Issuer,
    /// `aud` / `azp` do not name the client.
    Audience,
    /// Expired, issued in the future or not yet valid, or missing times.
    Time,
    /// `nonce` missing or different.
    Nonce,
    /// `sub` missing or unusable.
    Subject,
}

impl TokenError {
    /// Short reason for logs and the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "token_malformed",
            Self::Algorithm => "token_algorithm",
            Self::UnknownKey => "token_unknown_key",
            Self::Signature => "token_signature",
            Self::Issuer => "token_issuer",
            Self::Audience => "token_audience",
            Self::Time => "token_time",
            Self::Nonce => "token_nonce",
            Self::Subject => "token_subject",
        }
    }
}

/// A public key from a key set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jwk {
    /// `kid`.
    pub kid: Option<String>,
    /// `alg`, if the key names one.
    pub alg: Option<String>,
    /// The key material.
    pub key: KeyMaterial,
}

/// RSA or EC public key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyMaterial {
    /// RSA modulus and exponent (big-endian).
    Rsa {
        /// Modulus.
        n: Vec<u8>,
        /// Exponent.
        e: Vec<u8>,
    },
    /// EC point, uncompressed (`04 || x || y`), and the curve.
    Ec {
        /// `P-256` or `P-384`.
        curve: Curve,
        /// The uncompressed point.
        point: Vec<u8>,
    },
}

/// Supported curves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// P-256 (`ES256`).
    P256,
    /// P-384 (`ES384`).
    P384,
}

fn b64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .ok()
}

/// Parses a JWKS document. Keys that are not signing keys of a supported type are
/// skipped. Returns `None` if the document is not a key set.
pub fn parse_jwks(doc: &Value) -> Option<Vec<Jwk>> {
    let keys = doc.get("keys")?.as_array()?;
    let mut out = Vec::new();
    for k in keys.iter().take(MAX_KEYS) {
        let get = |name: &str| k.get(name).and_then(Value::as_str);
        if get("use").is_some_and(|u| u != "sig") {
            continue;
        }
        let key = match get("kty") {
            Some("RSA") => match (get("n").and_then(b64), get("e").and_then(b64)) {
                (Some(n), Some(e)) if !n.is_empty() && !e.is_empty() => KeyMaterial::Rsa { n, e },
                _ => continue,
            },
            Some("EC") => {
                let (curve, len) = match get("crv") {
                    Some("P-256") => (Curve::P256, 32),
                    Some("P-384") => (Curve::P384, 48),
                    _ => continue,
                };
                match (get("x").and_then(b64), get("y").and_then(b64)) {
                    (Some(x), Some(y)) if x.len() == len && y.len() == len => {
                        let mut point = Vec::with_capacity(1 + 2 * len);
                        point.push(4);
                        point.extend_from_slice(&x);
                        point.extend_from_slice(&y);
                        KeyMaterial::Ec { curve, point }
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        out.push(Jwk {
            kid: get("kid").map(str::to_owned),
            alg: get("alg").map(str::to_owned),
            key,
        });
    }
    Some(out)
}

/// What the token must say.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    /// The issuer (from the discovery document, checked against the setting).
    pub issuer: &'a str,
    /// The client id.
    pub client_id: &'a str,
    /// The nonce sent with the authorization request.
    pub nonce: &'a str,
    /// Now (Unix seconds).
    pub now: i64,
}

fn verify_with(alg: &str, key: &KeyMaterial, message: &[u8], sig: &[u8]) -> bool {
    match (alg, key) {
        ("RS256" | "RS384" | "RS512" | "PS256", KeyMaterial::Rsa { n, e }) => {
            let params: &signature::RsaParameters = match alg {
                "RS256" => &signature::RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &signature::RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &signature::RSA_PKCS1_2048_8192_SHA512,
                _ => &signature::RSA_PSS_2048_8192_SHA256,
            };
            RsaPublicKeyComponents { n, e }
                .verify(params, message, sig)
                .is_ok()
        }
        (
            "ES256",
            KeyMaterial::Ec {
                curve: Curve::P256,
                point,
            },
        ) => UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
            .verify(message, sig)
            .is_ok(),
        (
            "ES384",
            KeyMaterial::Ec {
                curve: Curve::P384,
                point,
            },
        ) => UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_FIXED, point)
            .verify(message, sig)
            .is_ok(),
        _ => false,
    }
}

const ALGORITHMS: [&str; 6] = ["RS256", "RS384", "RS512", "PS256", "ES256", "ES384"];

/// The `kid` of a token's header, if it has a well-formed header with one.
pub fn header_kid(token: &str) -> Option<String> {
    let header = token.split('.').next()?;
    let v: Value = serde_json::from_slice(&b64(header)?).ok()?;
    v.get("kid").and_then(Value::as_str).map(str::to_owned)
}

/// Verifies the signature of `token` with `keys` and checks its claims. Returns
/// the claims.
///
/// # Errors
///
/// See [`TokenError`].
pub fn verify(
    token: &str,
    keys: &[Jwk],
    expected: &Expected<'_>,
) -> Result<Map<String, Value>, TokenError> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(TokenError::Malformed);
    }
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(TokenError::Malformed);
    };
    let header: Value = serde_json::from_slice(&b64(h).ok_or(TokenError::Malformed)?)
        .map_err(|_| TokenError::Malformed)?;
    let header = header.as_object().ok_or(TokenError::Malformed)?;
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or(TokenError::Algorithm)?;
    if !ALGORITHMS.contains(&alg) || header.contains_key("crit") {
        return Err(TokenError::Algorithm);
    }
    let sig = b64(s).ok_or(TokenError::Malformed)?;
    let message = &token.as_bytes()[..h.len() + 1 + p.len()];

    let kid = header.get("kid").and_then(Value::as_str);
    let candidates: Vec<&Jwk> = keys
        .iter()
        .filter(|k| kid.is_none() || k.kid.as_deref() == kid)
        .filter(|k| k.alg.as_deref().is_none_or(|a| a == alg))
        .collect();
    if candidates.is_empty() {
        return Err(if kid.is_some() {
            TokenError::UnknownKey
        } else {
            TokenError::Signature
        });
    }
    if !candidates
        .iter()
        .any(|k| verify_with(alg, &k.key, message, &sig))
    {
        return Err(TokenError::Signature);
    }

    let claims: Value = serde_json::from_slice(&b64(p).ok_or(TokenError::Malformed)?)
        .map_err(|_| TokenError::Malformed)?;
    let Value::Object(claims) = claims else {
        return Err(TokenError::Malformed);
    };
    check_claims(&claims, expected)?;
    Ok(claims)
}

fn check_claims(c: &Map<String, Value>, x: &Expected<'_>) -> Result<(), TokenError> {
    if c.get("iss").and_then(Value::as_str) != Some(x.issuer) {
        return Err(TokenError::Issuer);
    }
    let audiences: Vec<&str> = match c.get("aud") {
        Some(Value::String(a)) => vec![a.as_str()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        _ => return Err(TokenError::Audience),
    };
    if !audiences.contains(&x.client_id) {
        return Err(TokenError::Audience);
    }
    let azp = c.get("azp").map(Value::as_str);
    match azp {
        Some(Some(azp)) if azp != x.client_id => return Err(TokenError::Audience),
        Some(None) => return Err(TokenError::Audience),
        None if audiences.len() > 1 => return Err(TokenError::Audience),
        _ => {}
    }
    let time = |name: &str| c.get(name).and_then(Value::as_i64);
    let exp = time("exp").ok_or(TokenError::Time)?;
    let iat = time("iat").ok_or(TokenError::Time)?;
    if x.now >= exp.saturating_add(LEEWAY) || iat > x.now.saturating_add(LEEWAY) {
        return Err(TokenError::Time);
    }
    if c.contains_key("nbf") {
        let nbf = time("nbf").ok_or(TokenError::Time)?;
        if nbf > x.now.saturating_add(LEEWAY) {
            return Err(TokenError::Time);
        }
    }
    let nonce = c
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or(TokenError::Nonce)?;
    if !crate::crypto::ct_eq(nonce.as_bytes(), x.nonce.as_bytes()) {
        return Err(TokenError::Nonce);
    }
    match c.get("sub").and_then(Value::as_str) {
        Some(s)
            if !s.is_empty() && s.chars().count() <= 255 && !s.chars().any(char::is_control) =>
        {
            Ok(())
        }
        _ => Err(TokenError::Subject),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};
    use serde_json::json;

    fn enc(v: &Value) -> String {
        crate::crypto::b64url(&serde_json::to_vec(v).unwrap())
    }

    struct Key {
        pair: EcdsaKeyPair,
        jwk: Jwk,
    }

    fn key(kid: &str) -> Key {
        let rng = SystemRandom::new();
        let pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pk8.as_ref(), &rng).unwrap();
        let point = pair.public_key().as_ref().to_vec();
        Key {
            jwk: Jwk {
                kid: Some(kid.into()),
                alg: None,
                key: KeyMaterial::Ec {
                    curve: Curve::P256,
                    point,
                },
            },
            pair,
        }
    }

    fn sign(k: &Key, header: &Value, claims: &Value) -> String {
        let msg = format!("{}.{}", enc(header), enc(claims));
        let sig = k.pair.sign(&SystemRandom::new(), msg.as_bytes()).unwrap();
        format!("{msg}.{}", crate::crypto::b64url(sig.as_ref()))
    }

    const NOW: i64 = 1_800_000_000;

    fn claims() -> Value {
        json!({ "iss": "https://idp.example", "aud": "app", "sub": "u1", "nonce": "n1",
                "exp": NOW + 300, "iat": NOW })
    }

    fn expected() -> Expected<'static> {
        Expected {
            issuer: "https://idp.example",
            client_id: "app",
            nonce: "n1",
            now: NOW,
        }
    }

    #[test]
    fn accepts_a_good_token_and_refuses_bad_ones() {
        let k = key("k1");
        let keys = vec![k.jwk.clone()];
        let h = json!({ "alg": "ES256", "kid": "k1" });
        assert!(verify(&sign(&k, &h, &claims()), &keys, &expected()).is_ok());

        let with = |f: &dyn Fn(&mut Value)| {
            let mut c = claims();
            f(&mut c);
            verify(&sign(&k, &h, &c), &keys, &expected())
        };
        assert_eq!(
            with(&|c| c["iss"] = json!("https://evil")),
            Err(TokenError::Issuer)
        );
        assert_eq!(
            with(&|c| c["aud"] = json!("other")),
            Err(TokenError::Audience)
        );
        assert_eq!(
            with(&|c| c["aud"] = json!(["app", "other"])),
            Err(TokenError::Audience)
        );
        assert!(with(&|c| {
            c["aud"] = json!(["app", "other"]);
            c["azp"] = json!("app");
        })
        .is_ok());
        assert_eq!(
            with(&|c| c["azp"] = json!("other")),
            Err(TokenError::Audience)
        );
        assert_eq!(with(&|c| c["exp"] = json!(NOW - 61)), Err(TokenError::Time));
        assert!(with(&|c| c["exp"] = json!(NOW - 30)).is_ok());
        assert_eq!(
            with(&|c| c["iat"] = json!(NOW + 120)),
            Err(TokenError::Time)
        );
        assert_eq!(
            with(&|c| c["nbf"] = json!(NOW + 120)),
            Err(TokenError::Time)
        );
        assert_eq!(with(&|c| c["nonce"] = json!("n2")), Err(TokenError::Nonce));
        assert_eq!(
            with(&|c| {
                c.as_object_mut().unwrap().remove("nonce");
            }),
            Err(TokenError::Nonce)
        );
        assert_eq!(with(&|c| c["sub"] = json!("")), Err(TokenError::Subject));

        // Another key with the same kid: bad signature.
        let other = key("k1");
        assert_eq!(
            verify(&sign(&other, &h, &claims()), &keys, &expected()),
            Err(TokenError::Signature)
        );
        // Unknown kid.
        let h2 = json!({ "alg": "ES256", "kid": "k9" });
        assert_eq!(
            verify(&sign(&k, &h2, &claims()), &keys, &expected()),
            Err(TokenError::UnknownKey)
        );
    }

    #[test]
    fn refuses_none_hmac_and_crit() {
        let k = key("k1");
        let keys = vec![k.jwk.clone()];
        let none = format!("{}.{}.", enc(&json!({ "alg": "none" })), enc(&claims()));
        assert_eq!(
            verify(&none, &keys, &expected()),
            Err(TokenError::Algorithm)
        );
        let hs = sign(&k, &json!({ "alg": "HS256", "kid": "k1" }), &claims());
        assert_eq!(verify(&hs, &keys, &expected()), Err(TokenError::Algorithm));
        let crit = sign(
            &k,
            &json!({ "alg": "ES256", "kid": "k1", "crit": ["x"] }),
            &claims(),
        );
        assert_eq!(
            verify(&crit, &keys, &expected()),
            Err(TokenError::Algorithm)
        );
        // A key that says it is for another algorithm is not used.
        let mut rs_only = k.jwk.clone();
        rs_only.alg = Some("RS256".into());
        let t = sign(&k, &json!({ "alg": "ES256", "kid": "k1" }), &claims());
        assert_eq!(
            verify(&t, &[rs_only], &expected()),
            Err(TokenError::UnknownKey)
        );
        assert_eq!(
            verify("a.b", &keys, &expected()),
            Err(TokenError::Malformed)
        );
    }

    #[test]
    fn parses_key_sets() {
        let doc = json!({ "keys": [
            { "kty": "RSA", "kid": "r", "n": "AQAB", "e": "AQAB", "use": "sig" },
            { "kty": "RSA", "kid": "enc", "n": "AQAB", "e": "AQAB", "use": "enc" },
            { "kty": "oct", "kid": "h", "k": "c2VjcmV0" },
            { "kty": "EC", "kid": "short", "crv": "P-256", "x": "AQAB", "y": "AQAB" }
        ]});
        let keys = parse_jwks(&doc).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].kid.as_deref(), Some("r"));
        assert!(parse_jwks(&json!({})).is_none());
    }
}
