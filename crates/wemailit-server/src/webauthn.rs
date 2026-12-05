//! A small WebAuthn verifier for passkeys and security keys
//! (design/mockups/passkeys.html, D21), written on `ring`, with attestation
//! `none` (D6).
//!
//! It checks exactly what the WebAuthn Level 3 specification asks of a relying
//! party that does not verify attestation (sections 7.1 "Registering a New
//! Credential" and 7.2 "Verifying an Authentication Assertion"), and nothing
//! is trusted that is not signed:
//!
//! - `clientDataJSON`: valid UTF-8 JSON (duplicate members refused), `type`
//!   exactly `webauthn.create` or `webauthn.get`, `challenge` (base64url) equal
//!   to the server's 32 random bytes (compared in constant time), `origin`
//!   exactly the server's public origin (scheme, host and port, D3),
//!   `crossOrigin` absent or `false`, no `topOrigin`. At most
//!   [`MAX_CLIENT_DATA`] bytes.
//! - `authenticatorData`: the SHA-256 of the relying party id (the exact host
//!   of `WEMAILIT_PUBLIC_URL`), the user-present **and** user-verified flags
//!   (D5), backup-state only with backup-eligible, attested credential data
//!   only at registration (credential id 16 to [`MAX_CREDENTIAL_ID`] bytes, a
//!   COSE key of at most [`MAX_COSE_KEY`] bytes), extensions skipped after
//!   being parsed, and no byte left over.
//! - The attestation object (registration): a CBOR map of exactly `fmt`
//!   (text), `attStmt` (a map, parsed but not verified: attestation is none)
//!   and `authData` (bytes), with nothing after it.
//! - The signature (sign-in, second step, Confirm It Is You): over
//!   `authenticatorData || SHA-256(clientDataJSON)` with the stored key: ES256
//!   (P-256, ASN.1 DER signature), `EdDSA` (Ed25519) or RS256 (`RSASSA-PKCS1-v1_5`
//!   with SHA-256, 2048 to 4096 bit keys).
//! - The signature counter rule (D16) is [`check_counter`]; the caller writes
//!   the new value with a guarded `UPDATE … WHERE sign_count < new`.
//!
//! CBOR is read by a strict minimal reader written here ([`cbor`]): definite
//! lengths only, no tags, no floating point, no duplicate map keys, at most
//! [`cbor::MAX_DEPTH`] levels and [`cbor::MAX_ITEMS`] items, every length
//! checked against the bytes left. No CBOR or WebAuthn crate is used.
//!
//! Nothing here logs or returns a credential id, key or signature in an
//! error: [`Refusal::reason`] is a fixed word for the audit log.

use ring::signature::{self, UnparsedPublicKey};
use serde::Deserialize;

use crate::crypto::{ct_eq, sha256};

/// Bytes of a challenge.
pub const CHALLENGE_BYTES: usize = 32;
/// Shortest credential id accepted (16 bytes of entropy, as the spec asks of
/// authenticators that make random ids).
pub const MIN_CREDENTIAL_ID: usize = 16;
/// Longest credential id (the spec's limit).
pub const MAX_CREDENTIAL_ID: usize = 1023;
/// Longest COSE public key accepted (an RSA-4096 key is about 530 bytes).
pub const MAX_COSE_KEY: usize = 1024;
/// Longest `clientDataJSON` accepted.
pub const MAX_CLIENT_DATA: usize = 4096;
/// Longest `authenticatorData` of an assertion accepted.
pub const MAX_AUTH_DATA: usize = 4096;
/// Longest attestation object accepted.
pub const MAX_ATTESTATION_OBJECT: usize = 16 * 1024;
/// Longest signature accepted (RSA-4096 gives 512 bytes).
pub const MAX_SIGNATURE: usize = 1024;

const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_BE: u8 = 0x08;
const FLAG_BS: u8 = 0x10;
const FLAG_AT: u8 = 0x40;
const FLAG_ED: u8 = 0x80;

/// Why an answer was refused. Only [`Refusal::reason`] leaves the server
/// (in the audit log); the person sees one uniform message (D18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not well-formed (JSON, base64url, CBOR, COSE or the byte layout).
    Malformed,
    /// A part is larger than allowed.
    TooLarge,
    /// `clientDataJSON.type` is not the expected one.
    WrongType,
    /// The challenge is not the one this server issued.
    WrongChallenge,
    /// The origin is not exactly the server's public origin.
    WrongOrigin,
    /// `crossOrigin: true`, or a `topOrigin`.
    CrossOrigin,
    /// The relying party id hash is not this server's.
    WrongRpId,
    /// The user-present flag is not set.
    UserNotPresent,
    /// The user-verified flag is not set (D5).
    UserNotVerified,
    /// Backup state without backup eligibility.
    BadBackupFlags,
    /// A key type or algorithm this server does not support.
    UnsupportedAlgorithm,
    /// The signature does not verify.
    BadSignature,
    /// The credential id is too short or too long.
    CredentialIdSize,
    /// Registration without attested credential data.
    MissingCredentialData,
    /// An assertion with attested credential data.
    UnexpectedCredentialData,
}

impl Refusal {
    /// A fixed word for the audit log.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::TooLarge => "too_large",
            Self::WrongType => "wrong_type",
            Self::WrongChallenge => "wrong_challenge",
            Self::WrongOrigin => "wrong_origin",
            Self::CrossOrigin => "cross_origin",
            Self::WrongRpId => "wrong_rp_id",
            Self::UserNotPresent => "user_not_present",
            Self::UserNotVerified => "user_not_verified",
            Self::BadBackupFlags => "bad_backup_flags",
            Self::UnsupportedAlgorithm => "unsupported_algorithm",
            Self::BadSignature => "bad_signature",
            Self::CredentialIdSize => "credential_id_size",
            Self::MissingCredentialData => "missing_credential_data",
            Self::UnexpectedCredentialData => "unexpected_credential_data",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for Refusal {}

/// A signature algorithm this server accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    /// ECDSA with P-256 and SHA-256 (COSE -7).
    Es256,
    /// Ed25519 (COSE -8).
    EdDsa,
    /// RSASSA-PKCS1-v1_5 with SHA-256 (COSE -257).
    Rs256,
}

impl Algorithm {
    /// Every supported algorithm, in the order offered to the browser.
    pub const ALL: [Self; 3] = [Self::Es256, Self::EdDsa, Self::Rs256];

    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Es256 => "es256",
            Self::EdDsa => "eddsa",
            Self::Rs256 => "rs256",
        }
    }

    /// From the stored value.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "es256" => Some(Self::Es256),
            "eddsa" => Some(Self::EdDsa),
            "rs256" => Some(Self::Rs256),
            _ => None,
        }
    }

    /// The COSE algorithm identifier.
    pub fn cose(self) -> i64 {
        match self {
            Self::Es256 => -7,
            Self::EdDsa => -8,
            Self::Rs256 => -257,
        }
    }
}

/// This server as a WebAuthn relying party: the exact host of the public URL
/// (the relying party id) and the exact origin answers must come from (D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    /// The relying party id: the public URL's host, lower case.
    pub id: String,
    /// The public origin, as a browser serialises it (`https://host[:port]`).
    pub origin: String,
}

impl RelyingParty {
    /// The relying party of a public origin, or `None` when passkeys cannot
    /// work there: only an `https` origin with a domain name (an IP address
    /// is not a valid relying party id), or `http://localhost` for
    /// development.
    pub fn from_public_origin(public_origin: &str) -> Option<Self> {
        let url = url::Url::parse(public_origin).ok()?;
        let host = match url.host()? {
            url::Host::Domain(d) => d.to_ascii_lowercase(),
            url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
        };
        match url.scheme() {
            "https" => {}
            "http" if host == "localhost" => {}
            _ => return None,
        }
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        Some(Self {
            id: host,
            origin: url.origin().ascii_serialization(),
        })
    }

    fn id_hash(&self) -> [u8; 32] {
        sha256(self.id.as_bytes())
    }
}

// ---------------------------------------------------------------------------
// clientDataJSON
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawClientData {
    #[serde(rename = "type")]
    typ: String,
    challenge: String,
    origin: String,
    #[serde(rename = "crossOrigin", default)]
    cross_origin: Option<bool>,
    #[serde(rename = "topOrigin", default)]
    top_origin: Option<serde_json::Value>,
}

/// The parts of `clientDataJSON` that are checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientData {
    /// `type`.
    pub typ: String,
    /// The decoded `challenge`.
    pub challenge: Vec<u8>,
    /// `origin`.
    pub origin: String,
    /// `crossOrigin`.
    pub cross_origin: Option<bool>,
    /// Whether a `topOrigin` member is present.
    pub has_top_origin: bool,
}

/// Decodes strict base64url without padding.
///
/// # Errors
///
/// [`Refusal::Malformed`] on anything else.
pub fn b64url_decode(s: &str) -> Result<Vec<u8>, Refusal> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .map_err(|_| Refusal::Malformed)
}

/// Parses `clientDataJSON` (no check of its values).
///
/// # Errors
///
/// [`Refusal::TooLarge`] or [`Refusal::Malformed`].
pub fn parse_client_data(json: &[u8]) -> Result<ClientData, Refusal> {
    if json.len() > MAX_CLIENT_DATA {
        return Err(Refusal::TooLarge);
    }
    let raw: RawClientData = serde_json::from_slice(json).map_err(|_| Refusal::Malformed)?;
    Ok(ClientData {
        typ: raw.typ,
        challenge: b64url_decode(&raw.challenge)?,
        origin: raw.origin,
        cross_origin: raw.cross_origin,
        has_top_origin: raw.top_origin.is_some(),
    })
}

/// The challenge an answer names, for finding the server's record of it
/// before the answer is checked. `None` when `clientDataJSON` is not
/// well-formed or the challenge is not [`CHALLENGE_BYTES`] long.
pub fn challenge_of(client_data_json: &[u8]) -> Option<[u8; CHALLENGE_BYTES]> {
    parse_client_data(client_data_json)
        .ok()?
        .challenge
        .try_into()
        .ok()
}

fn check_client_data(
    cd: &ClientData,
    typ: &str,
    challenge: &[u8; CHALLENGE_BYTES],
    rp: &RelyingParty,
) -> Result<(), Refusal> {
    if cd.typ != typ {
        return Err(Refusal::WrongType);
    }
    if cd.challenge.len() != CHALLENGE_BYTES || !ct_eq(&cd.challenge, challenge) {
        return Err(Refusal::WrongChallenge);
    }
    if cd.origin != rp.origin {
        return Err(Refusal::WrongOrigin);
    }
    if cd.cross_origin == Some(true) || cd.has_top_origin {
        return Err(Refusal::CrossOrigin);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// COSE keys
// ---------------------------------------------------------------------------

/// A public key decoded from its COSE form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoseKey {
    /// P-256 point.
    Es256 {
        /// x coordinate.
        x: [u8; 32],
        /// y coordinate.
        y: [u8; 32],
    },
    /// Ed25519 public key.
    EdDsa {
        /// The 32-byte key.
        x: [u8; 32],
    },
    /// RSA public key.
    Rs256 {
        /// Modulus, big-endian.
        n: Vec<u8>,
        /// Public exponent, big-endian.
        e: Vec<u8>,
    },
}

impl CoseKey {
    /// Its algorithm.
    pub fn algorithm(&self) -> Algorithm {
        match self {
            Self::Es256 { .. } => Algorithm::Es256,
            Self::EdDsa { .. } => Algorithm::EdDsa,
            Self::Rs256 { .. } => Algorithm::Rs256,
        }
    }

    /// Decodes a COSE key (a CBOR map with integer labels) from exactly
    /// `bytes`.
    ///
    /// # Errors
    ///
    /// [`Refusal::TooLarge`], [`Refusal::Malformed`] or
    /// [`Refusal::UnsupportedAlgorithm`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes.len() > MAX_COSE_KEY {
            return Err(Refusal::TooLarge);
        }
        let item = cbor::decode_exact(bytes)?;
        Self::from_cbor(&item)
    }

    fn from_cbor(item: &cbor::Item) -> Result<Self, Refusal> {
        let cbor::Item::Map(entries) = item else {
            return Err(Refusal::Malformed);
        };
        let mut labels = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            let label = k.as_int().ok_or(Refusal::Malformed)?;
            labels.push((label, v));
        }
        let get = |label: i64| labels.iter().find(|(l, _)| *l == label).map(|(_, v)| *v);
        let kty = get(1)
            .and_then(cbor::Item::as_int)
            .ok_or(Refusal::Malformed)?;
        let alg = get(3)
            .and_then(cbor::Item::as_int)
            .ok_or(Refusal::Malformed)?;
        let bytes = |label: i64| match get(label) {
            Some(cbor::Item::Bytes(b)) => Ok(b.as_slice()),
            _ => Err(Refusal::Malformed),
        };
        match (kty, alg) {
            // EC2, ES256: crv P-256, uncompressed coordinates.
            (2, -7) => {
                if get(-1).and_then(cbor::Item::as_int) != Some(1) {
                    return Err(Refusal::UnsupportedAlgorithm);
                }
                let x: [u8; 32] = bytes(-2)?.try_into().map_err(|_| Refusal::Malformed)?;
                let y: [u8; 32] = bytes(-3)?.try_into().map_err(|_| Refusal::Malformed)?;
                Ok(Self::Es256 { x, y })
            }
            // OKP, EdDSA: crv Ed25519 only.
            (1, -8) => {
                if get(-1).and_then(cbor::Item::as_int) != Some(6) {
                    return Err(Refusal::UnsupportedAlgorithm);
                }
                let x: [u8; 32] = bytes(-2)?.try_into().map_err(|_| Refusal::Malformed)?;
                Ok(Self::EdDsa { x })
            }
            // RSA, RS256: 2048 to 4096 bit modulus without leading zero.
            (3, -257) => {
                let n = bytes(-1)?;
                let e = bytes(-2)?;
                if !(256..=512).contains(&n.len()) || n[0] == 0 {
                    return Err(Refusal::UnsupportedAlgorithm);
                }
                if e.is_empty() || e.len() > 4 || e[0] == 0 {
                    return Err(Refusal::UnsupportedAlgorithm);
                }
                Ok(Self::Rs256 {
                    n: n.to_vec(),
                    e: e.to_vec(),
                })
            }
            _ => Err(Refusal::UnsupportedAlgorithm),
        }
    }

    /// Whether the key can ever verify a signature (checked once, at
    /// registration): an ES256 point must be on the P-256 curve (validated
    /// by `ring` as an ECDH peer key), and an RSA key must have an odd
    /// modulus of at least 2048 bits and an odd exponent of at least 3, as
    /// `ring` requires when it verifies.
    ///
    /// # Errors
    ///
    /// [`Refusal::UnsupportedAlgorithm`].
    pub fn check_usable(&self) -> Result<(), Refusal> {
        match self {
            Self::Es256 { x, y } => {
                let mut point = Vec::with_capacity(65);
                point.push(0x04);
                point.extend_from_slice(x);
                point.extend_from_slice(y);
                let rng = ring::rand::SystemRandom::new();
                let mine = ring::agreement::EphemeralPrivateKey::generate(
                    &ring::agreement::ECDH_P256,
                    &rng,
                )
                .map_err(|_| Refusal::UnsupportedAlgorithm)?;
                let peer =
                    ring::agreement::UnparsedPublicKey::new(&ring::agreement::ECDH_P256, point);
                ring::agreement::agree_ephemeral(mine, &peer, |_| ())
                    .map_err(|_| Refusal::UnsupportedAlgorithm)
            }
            // `ring` takes any 32 bytes as an Ed25519 key; a bad one harms
            // only the account that registers it (N-d).
            Self::EdDsa { .. } => Ok(()),
            Self::Rs256 { n, e } => {
                let bits = n.len() * 8 - n.first().map_or(8, |b| b.leading_zeros() as usize);
                let odd_n = n.last().is_some_and(|b| b & 1 == 1);
                let exponent = e.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
                if bits < 2048 || !odd_n || exponent < 3 || exponent & 1 == 0 {
                    return Err(Refusal::UnsupportedAlgorithm);
                }
                Ok(())
            }
        }
    }

    fn verify(&self, message: &[u8], sig: &[u8]) -> Result<(), Refusal> {
        let ok = match self {
            Self::Es256 { x, y } => {
                let mut point = Vec::with_capacity(65);
                point.push(0x04);
                point.extend_from_slice(x);
                point.extend_from_slice(y);
                UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, point)
                    .verify(message, sig)
                    .is_ok()
            }
            Self::EdDsa { x } => UnparsedPublicKey::new(&signature::ED25519, x)
                .verify(message, sig)
                .is_ok(),
            Self::Rs256 { n, e } => signature::RsaPublicKeyComponents { n, e }
                .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, sig)
                .is_ok(),
        };
        if ok {
            Ok(())
        } else {
            Err(Refusal::BadSignature)
        }
    }
}

// ---------------------------------------------------------------------------
// authenticatorData
// ---------------------------------------------------------------------------

/// Attested credential data (registration only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestedCredential {
    /// The authenticator model id (stored, never shown).
    pub aaguid: [u8; 16],
    /// The credential id.
    pub credential_id: Vec<u8>,
    /// The COSE key exactly as sent (stored).
    pub public_key: Vec<u8>,
    /// The decoded key.
    pub key: CoseKey,
}

/// Parsed `authenticatorData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthData {
    /// SHA-256 of the relying party id.
    pub rp_id_hash: [u8; 32],
    /// Flags.
    pub flags: u8,
    /// Signature counter.
    pub sign_count: u32,
    /// Attested credential data, when the AT flag is set.
    pub attested: Option<AttestedCredential>,
}

impl AuthData {
    /// Backup eligible (the BE flag).
    pub fn backup_eligible(&self) -> bool {
        self.flags & FLAG_BE != 0
    }

    /// Backed up (the BS flag).
    pub fn backup_state(&self) -> bool {
        self.flags & FLAG_BS != 0
    }
}

/// Parses `authenticatorData`, requiring every byte to be accounted for.
///
/// # Errors
///
/// [`Refusal::Malformed`], [`Refusal::CredentialIdSize`],
/// [`Refusal::TooLarge`] or [`Refusal::UnsupportedAlgorithm`].
pub fn parse_auth_data(bytes: &[u8]) -> Result<AuthData, Refusal> {
    if bytes.len() < 37 {
        return Err(Refusal::Malformed);
    }
    let rp_id_hash: [u8; 32] = bytes[..32].try_into().map_err(|_| Refusal::Malformed)?;
    let flags = bytes[32];
    let sign_count = u32::from_be_bytes(bytes[33..37].try_into().map_err(|_| Refusal::Malformed)?);
    let mut rest = &bytes[37..];
    let attested = if flags & FLAG_AT == 0 {
        None
    } else {
        if rest.len() < 18 {
            return Err(Refusal::Malformed);
        }
        let aaguid: [u8; 16] = rest[..16].try_into().map_err(|_| Refusal::Malformed)?;
        let len = usize::from(u16::from_be_bytes([rest[16], rest[17]]));
        rest = &rest[18..];
        if !(MIN_CREDENTIAL_ID..=MAX_CREDENTIAL_ID).contains(&len) {
            return Err(Refusal::CredentialIdSize);
        }
        if rest.len() < len {
            return Err(Refusal::Malformed);
        }
        let credential_id = rest[..len].to_vec();
        rest = &rest[len..];
        let (item, used) = cbor::decode_one(rest)?;
        if used > MAX_COSE_KEY {
            return Err(Refusal::TooLarge);
        }
        let key = CoseKey::from_cbor(&item)?;
        let public_key = rest[..used].to_vec();
        rest = &rest[used..];
        Some(AttestedCredential {
            aaguid,
            credential_id,
            public_key,
            key,
        })
    };
    if flags & FLAG_ED != 0 {
        let (item, used) = cbor::decode_one(rest)?;
        if !matches!(item, cbor::Item::Map(_)) {
            return Err(Refusal::Malformed);
        }
        rest = &rest[used..];
    }
    if !rest.is_empty() {
        return Err(Refusal::Malformed);
    }
    Ok(AuthData {
        rp_id_hash,
        flags,
        sign_count,
        attested,
    })
}

fn check_auth_data(ad: &AuthData, rp: &RelyingParty) -> Result<(), Refusal> {
    if !ct_eq(&ad.rp_id_hash, &rp.id_hash()) {
        return Err(Refusal::WrongRpId);
    }
    if ad.flags & FLAG_UP == 0 {
        return Err(Refusal::UserNotPresent);
    }
    if ad.flags & FLAG_UV == 0 {
        return Err(Refusal::UserNotVerified);
    }
    if ad.flags & FLAG_BS != 0 && ad.flags & FLAG_BE == 0 {
        return Err(Refusal::BadBackupFlags);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Registration and assertion
// ---------------------------------------------------------------------------

/// A credential that passed registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCredential {
    /// Credential id.
    pub credential_id: Vec<u8>,
    /// COSE key as sent.
    pub public_key: Vec<u8>,
    /// Its algorithm.
    pub algorithm: Algorithm,
    /// Authenticator model id.
    pub aaguid: [u8; 16],
    /// Initial signature counter.
    pub sign_count: u32,
    /// Backup eligible.
    pub backup_eligible: bool,
    /// Backed up.
    pub backup_state: bool,
}

/// Verifies a registration answer (`navigator.credentials.create`) against
/// the challenge the server issued. Attestation is not verified (none, D6);
/// `attStmt` must still be a well-formed map.
///
/// # Errors
///
/// The [`Refusal`].
pub fn verify_registration(
    rp: &RelyingParty,
    challenge: &[u8; CHALLENGE_BYTES],
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<NewCredential, Refusal> {
    if attestation_object.len() > MAX_ATTESTATION_OBJECT {
        return Err(Refusal::TooLarge);
    }
    let cd = parse_client_data(client_data_json)?;
    check_client_data(&cd, "webauthn.create", challenge, rp)?;
    let att = cbor::decode_exact(attestation_object)?;
    let cbor::Item::Map(entries) = &att else {
        return Err(Refusal::Malformed);
    };
    let (mut fmt, mut stmt, mut auth) = (None, None, None);
    for (k, v) in entries {
        match (k, v) {
            (cbor::Item::Text(k), cbor::Item::Text(_)) if k == "fmt" => fmt = Some(()),
            (cbor::Item::Text(k), cbor::Item::Map(_)) if k == "attStmt" => stmt = Some(()),
            (cbor::Item::Text(k), cbor::Item::Bytes(b)) if k == "authData" => auth = Some(b),
            _ => return Err(Refusal::Malformed),
        }
    }
    let (Some(()), Some(()), Some(auth)) = (fmt, stmt, auth) else {
        return Err(Refusal::Malformed);
    };
    let ad = parse_auth_data(auth)?;
    check_auth_data(&ad, rp)?;
    let Some(cred) = ad.attested.clone() else {
        return Err(Refusal::MissingCredentialData);
    };
    // L9: a key that could never verify is refused now, not at first use.
    cred.key.check_usable()?;
    Ok(NewCredential {
        algorithm: cred.key.algorithm(),
        credential_id: cred.credential_id,
        public_key: cred.public_key,
        aaguid: cred.aaguid,
        sign_count: ad.sign_count,
        backup_eligible: ad.backup_eligible(),
        backup_state: ad.backup_state(),
    })
}

/// What a verified assertion says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedAssertion {
    /// The signature counter.
    pub sign_count: u32,
    /// Backup eligible.
    pub backup_eligible: bool,
    /// Backed up.
    pub backup_state: bool,
}

/// The stored credential an assertion is checked against.
#[derive(Debug, Clone, Copy)]
pub struct StoredKey<'a> {
    /// The COSE key as stored at registration.
    pub public_key: &'a [u8],
    /// The stored algorithm (must match the key).
    pub algorithm: Algorithm,
}

/// Verifies an assertion (`navigator.credentials.get`) against the challenge
/// the server issued and the stored key.
///
/// # Errors
///
/// The [`Refusal`].
pub fn verify_assertion(
    rp: &RelyingParty,
    challenge: &[u8; CHALLENGE_BYTES],
    key: StoredKey<'_>,
    client_data_json: &[u8],
    authenticator_data: &[u8],
    sig: &[u8],
) -> Result<VerifiedAssertion, Refusal> {
    if authenticator_data.len() > MAX_AUTH_DATA || sig.len() > MAX_SIGNATURE {
        return Err(Refusal::TooLarge);
    }
    let cd = parse_client_data(client_data_json)?;
    check_client_data(&cd, "webauthn.get", challenge, rp)?;
    let ad = parse_auth_data(authenticator_data)?;
    if ad.attested.is_some() {
        return Err(Refusal::UnexpectedCredentialData);
    }
    check_auth_data(&ad, rp)?;
    let cose = CoseKey::decode(key.public_key)?;
    if cose.algorithm() != key.algorithm {
        return Err(Refusal::UnsupportedAlgorithm);
    }
    let mut message = Vec::with_capacity(authenticator_data.len() + 32);
    message.extend_from_slice(authenticator_data);
    message.extend_from_slice(&sha256(client_data_json));
    cose.verify(&message, sig)?;
    Ok(VerifiedAssertion {
        sign_count: ad.sign_count,
        backup_eligible: ad.backup_eligible(),
        backup_state: ad.backup_state(),
    })
}

/// The outcome of the signature counter rule (D16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterCheck {
    /// Accepted; write this new value (guarded: only if it is higher than the
    /// stored one), or nothing for a key that always reports 0.
    Accepted(Option<u32>),
    /// The key's counter was above 0 and the new one is not higher: refuse and
    /// pause the key.
    Regressed,
}

/// The counter rule: a counter of 0 on both sides is a key without a counter
/// (synced passkeys), never flagged; otherwise the new value must be higher
/// than the stored one.
pub fn check_counter(stored: i64, new: u32) -> CounterCheck {
    let new_wide = i64::from(new);
    if stored <= 0 && new == 0 {
        CounterCheck::Accepted(None)
    } else if new_wide > stored {
        CounterCheck::Accepted(Some(new))
    } else {
        CounterCheck::Regressed
    }
}

// ---------------------------------------------------------------------------
// CBOR
// ---------------------------------------------------------------------------

/// A strict minimal CBOR (RFC 8949) reader for exactly what WebAuthn needs.
pub mod cbor {
    use super::Refusal;

    /// Deepest nesting accepted.
    pub const MAX_DEPTH: usize = 8;
    /// Most data items in one decode.
    pub const MAX_ITEMS: usize = 512;

    /// A decoded data item.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Item {
        /// Unsigned integer (major type 0).
        Uint(u64),
        /// Negative integer `-1 - n` (major type 1), holding `n`.
        Nint(u64),
        /// Byte string.
        Bytes(Vec<u8>),
        /// Text string (valid UTF-8).
        Text(String),
        /// Array.
        Array(Vec<Item>),
        /// Map, in the order sent; keys are distinct.
        Map(Vec<(Item, Item)>),
        /// `false` or `true`.
        Bool(bool),
        /// `null`.
        Null,
    }

    impl Item {
        /// The value of an integer that fits `i64`.
        pub fn as_int(&self) -> Option<i64> {
            match self {
                Self::Uint(n) => i64::try_from(*n).ok(),
                Self::Nint(n) => i64::try_from(*n).ok().map(|n| -1 - n),
                _ => None,
            }
        }
    }

    struct Reader<'a> {
        buf: &'a [u8],
        pos: usize,
        items: usize,
    }

    impl Reader<'_> {
        fn byte(&mut self) -> Result<u8, Refusal> {
            let b = *self.buf.get(self.pos).ok_or(Refusal::Malformed)?;
            self.pos += 1;
            Ok(b)
        }

        fn take(&mut self, n: usize) -> Result<&[u8], Refusal> {
            let end = self.pos.checked_add(n).ok_or(Refusal::Malformed)?;
            let s = self.buf.get(self.pos..end).ok_or(Refusal::Malformed)?;
            self.pos = end;
            Ok(s)
        }

        fn remaining(&self) -> usize {
            self.buf.len() - self.pos
        }

        fn argument(&mut self, info: u8) -> Result<u64, Refusal> {
            Ok(match info {
                0..=23 => u64::from(info),
                24 => u64::from(self.byte()?),
                25 => {
                    let b = self.take(2)?;
                    u64::from(u16::from_be_bytes([b[0], b[1]]))
                }
                26 => {
                    let b = self.take(4)?;
                    u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                }
                27 => {
                    let b = self.take(8)?;
                    let mut a = [0u8; 8];
                    a.copy_from_slice(b);
                    u64::from_be_bytes(a)
                }
                // 28 to 30 are reserved; 31 is an indefinite length.
                _ => return Err(Refusal::Malformed),
            })
        }

        fn length(&mut self, info: u8) -> Result<usize, Refusal> {
            let n = usize::try_from(self.argument(info)?).map_err(|_| Refusal::Malformed)?;
            // Every element takes at least one byte: a length beyond the
            // bytes left is malformed, whatever it counts.
            if n > self.remaining() {
                return Err(Refusal::Malformed);
            }
            Ok(n)
        }

        fn item(&mut self, depth: usize) -> Result<Item, Refusal> {
            if depth > MAX_DEPTH {
                return Err(Refusal::Malformed);
            }
            self.items += 1;
            if self.items > MAX_ITEMS {
                return Err(Refusal::TooLarge);
            }
            let initial = self.byte()?;
            let (major, info) = (initial >> 5, initial & 0x1f);
            match major {
                0 => Ok(Item::Uint(self.argument(info)?)),
                1 => Ok(Item::Nint(self.argument(info)?)),
                2 => {
                    let n = self.length(info)?;
                    Ok(Item::Bytes(self.take(n)?.to_vec()))
                }
                3 => {
                    let n = self.length(info)?;
                    let s = std::str::from_utf8(self.take(n)?).map_err(|_| Refusal::Malformed)?;
                    Ok(Item::Text(s.to_owned()))
                }
                4 => {
                    let n = self.length(info)?;
                    // Never trust a length for memory: at most MAX_ITEMS (N-c).
                    let mut v = Vec::with_capacity(n.min(MAX_ITEMS));
                    for _ in 0..n {
                        v.push(self.item(depth + 1)?);
                    }
                    Ok(Item::Array(v))
                }
                5 => {
                    let n = self.length(info)?;
                    let mut v: Vec<(Item, Item)> = Vec::with_capacity(n.min(MAX_ITEMS));
                    for _ in 0..n {
                        let k = self.item(depth + 1)?;
                        if v.iter().any(|(e, _)| *e == k) {
                            return Err(Refusal::Malformed);
                        }
                        let val = self.item(depth + 1)?;
                        v.push((k, val));
                    }
                    Ok(Item::Map(v))
                }
                // Tags (6) and floats or other simple values (7) are not used.
                7 => match info {
                    20 => Ok(Item::Bool(false)),
                    21 => Ok(Item::Bool(true)),
                    22 => Ok(Item::Null),
                    _ => Err(Refusal::Malformed),
                },
                _ => Err(Refusal::Malformed),
            }
        }
    }

    /// Decodes one data item at the start of `buf`; returns it and the bytes
    /// it took.
    ///
    /// # Errors
    ///
    /// [`Refusal::Malformed`] or [`Refusal::TooLarge`].
    pub fn decode_one(buf: &[u8]) -> Result<(Item, usize), Refusal> {
        let mut r = Reader {
            buf,
            pos: 0,
            items: 0,
        };
        let item = r.item(0)?;
        Ok((item, r.pos))
    }

    /// Decodes exactly one data item filling `buf`.
    ///
    /// # Errors
    ///
    /// [`Refusal::Malformed`] (also for trailing bytes) or
    /// [`Refusal::TooLarge`].
    pub fn decode_exact(buf: &[u8]) -> Result<Item, Refusal> {
        let (item, used) = decode_one(buf)?;
        if used == buf.len() {
            Ok(item)
        } else {
            Err(Refusal::Malformed)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    //! Test vectors made here: keys are generated in the test, and the
    //! registration and assertion messages are built by hand byte by byte, as
    //! an authenticator and a browser would, with a minimal CBOR encoder.

    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair, RsaKeyPair};

    const RSA_KEY: &[u8] = include_bytes!("../tests/fixtures/sso_test_rsa_key.pk8");

    fn rp() -> RelyingParty {
        RelyingParty::from_public_origin("https://webmail.example.com").unwrap()
    }

    // --- a minimal CBOR encoder ---
    fn head(major: u8, n: u64, out: &mut Vec<u8>) {
        let m = major << 5;
        if n < 24 {
            out.push(m | u8::try_from(n).unwrap());
        } else if n <= 0xff {
            out.push(m | 0x18);
            out.push(u8::try_from(n).unwrap());
        } else if n <= 0xffff {
            out.push(m | 0x19);
            out.extend_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
        } else {
            out.push(m | 0x1a);
            out.extend_from_slice(&u32::try_from(n).unwrap().to_be_bytes());
        }
    }
    fn int(v: i64, out: &mut Vec<u8>) {
        if v >= 0 {
            head(0, v.unsigned_abs(), out);
        } else {
            head(1, (-1 - v).unsigned_abs(), out);
        }
    }
    fn bstr(b: &[u8], out: &mut Vec<u8>) {
        head(2, b.len() as u64, out);
        out.extend_from_slice(b);
    }
    fn tstr(s: &str, out: &mut Vec<u8>) {
        head(3, s.len() as u64, out);
        out.extend_from_slice(s.as_bytes());
    }

    struct Key {
        alg: Algorithm,
        es: Option<EcdsaKeyPair>,
        ed: Option<Ed25519KeyPair>,
        rsa: Option<RsaKeyPair>,
    }

    impl Key {
        fn es256() -> Self {
            let rng = SystemRandom::new();
            let alg = &signature::ECDSA_P256_SHA256_ASN1_SIGNING;
            let pk8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
            Self {
                alg: Algorithm::Es256,
                es: Some(EcdsaKeyPair::from_pkcs8(alg, pk8.as_ref(), &rng).unwrap()),
                ed: None,
                rsa: None,
            }
        }
        fn eddsa() -> Self {
            let pk8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
            Self {
                alg: Algorithm::EdDsa,
                es: None,
                ed: Some(Ed25519KeyPair::from_pkcs8(pk8.as_ref()).unwrap()),
                rsa: None,
            }
        }
        fn rs256() -> Self {
            Self {
                alg: Algorithm::Rs256,
                es: None,
                ed: None,
                rsa: Some(RsaKeyPair::from_pkcs8(RSA_KEY).unwrap()),
            }
        }
        fn cose(&self) -> Vec<u8> {
            let mut o = Vec::new();
            match self.alg {
                Algorithm::Es256 => {
                    let p = self.es.as_ref().unwrap().public_key().as_ref().to_vec();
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
                }
                Algorithm::EdDsa => {
                    let p = self.ed.as_ref().unwrap().public_key().as_ref().to_vec();
                    head(5, 4, &mut o);
                    int(1, &mut o);
                    int(1, &mut o);
                    int(3, &mut o);
                    int(-8, &mut o);
                    int(-1, &mut o);
                    int(6, &mut o);
                    int(-2, &mut o);
                    bstr(&p, &mut o);
                }
                Algorithm::Rs256 => {
                    let c: ring::rsa::PublicKeyComponents<Vec<u8>> =
                        self.rsa.as_ref().unwrap().public().into();
                    head(5, 4, &mut o);
                    int(1, &mut o);
                    int(3, &mut o);
                    int(3, &mut o);
                    int(-257, &mut o);
                    int(-1, &mut o);
                    bstr(&c.n, &mut o);
                    int(-2, &mut o);
                    bstr(&c.e, &mut o);
                }
            }
            o
        }
        fn sign(&self, msg: &[u8]) -> Vec<u8> {
            let rng = SystemRandom::new();
            match self.alg {
                Algorithm::Es256 => self
                    .es
                    .as_ref()
                    .unwrap()
                    .sign(&rng, msg)
                    .unwrap()
                    .as_ref()
                    .to_vec(),
                Algorithm::EdDsa => self.ed.as_ref().unwrap().sign(msg).as_ref().to_vec(),
                Algorithm::Rs256 => {
                    let k = self.rsa.as_ref().unwrap();
                    let mut sig = vec![0; k.public().modulus_len()];
                    k.sign(&signature::RSA_PKCS1_SHA256, &rng, msg, &mut sig)
                        .unwrap();
                    sig
                }
            }
        }
    }

    fn client_data(typ: &str, challenge: &[u8], origin: &str, extra: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{typ}","challenge":"{}","origin":"{origin}"{extra}}}"#,
            crate::crypto::b64url(challenge)
        )
        .into_bytes()
    }

    fn auth_data(rp_id: &str, flags: u8, count: u32, attested: Option<(&[u8], &[u8])>) -> Vec<u8> {
        let mut o = sha256(rp_id.as_bytes()).to_vec();
        o.push(flags);
        o.extend_from_slice(&count.to_be_bytes());
        if let Some((id, cose)) = attested {
            o.extend_from_slice(&[7u8; 16]);
            o.extend_from_slice(&u16::try_from(id.len()).unwrap().to_be_bytes());
            o.extend_from_slice(id);
            o.extend_from_slice(cose);
        }
        o
    }

    fn attestation(auth: &[u8]) -> Vec<u8> {
        let mut o = Vec::new();
        head(5, 3, &mut o);
        tstr("fmt", &mut o);
        tstr("none", &mut o);
        tstr("attStmt", &mut o);
        head(5, 0, &mut o);
        tstr("authData", &mut o);
        bstr(auth, &mut o);
        o
    }

    const OK: u8 = FLAG_UP | FLAG_UV;
    const CH: [u8; 32] = [9u8; 32];
    const CRED: [u8; 32] = [5u8; 32];

    fn register(key: &Key, flags: u8) -> Result<NewCredential, Refusal> {
        let cose = key.cose();
        let ad = auth_data(
            "webmail.example.com",
            flags | FLAG_AT,
            0,
            Some((&CRED, &cose)),
        );
        let cd = client_data("webauthn.create", &CH, "https://webmail.example.com", "");
        verify_registration(&rp(), &CH, &cd, &attestation(&ad))
    }

    fn assert_with(
        key: &Key,
        cd: &[u8],
        ad: &[u8],
        tamper: impl FnOnce(&mut Vec<u8>),
    ) -> Result<VerifiedAssertion, Refusal> {
        let cose = key.cose();
        let mut msg = ad.to_vec();
        msg.extend_from_slice(&sha256(cd));
        let mut sig = key.sign(&msg);
        tamper(&mut sig);
        verify_assertion(
            &rp(),
            &CH,
            StoredKey {
                public_key: &cose,
                algorithm: key.alg,
            },
            cd,
            ad,
            &sig,
        )
    }

    fn good_cd() -> Vec<u8> {
        client_data("webauthn.get", &CH, "https://webmail.example.com", "")
    }

    fn good_ad(count: u32) -> Vec<u8> {
        auth_data("webmail.example.com", OK, count, None)
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// A published known-answer vector (RFC 8032 section 7.1, TEST 1) checked
    /// through the COSE key path, so the verifier is not only tested against
    /// itself.
    #[test]
    fn rfc8032_ed25519_known_answer() {
        let x: [u8; 32] = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
            .try_into()
            .unwrap();
        let sig = hex(concat!(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        ));
        let key = CoseKey::EdDsa { x };
        assert_eq!(key.verify(b"", &sig), Ok(()));
        assert_eq!(key.verify(b"x", &sig), Err(Refusal::BadSignature));
        let mut bad = sig.clone();
        bad[0] ^= 1;
        assert_eq!(key.verify(b"", &bad), Err(Refusal::BadSignature));
    }

    // Bytes captured once from a run of the software authenticator above and
    // pinned (L10 of the security review). They are NOT the W3C WebAuthn
    // test vectors: those could not be reproduced here with certainty, so
    // none were typed in. What pinning adds: the verifier is checked against
    // fixed bytes that no longer pass through the test encoder, so a change
    // to the encoder, the reader or the byte layout they share shows up here.
    const PINNED_ES256_COSE: &str = concat!(
        "a5010203262001215820",
        "af8cb27d580ae42911f3893822fe4cb86867fa821ab368450c61a97577bb3abf",
        "225820",
        "ce3f2566063c2809b38bd075bca1a9b327bc863dc36f11cec39fdc1b86333f31"
    );
    const PINNED_ES256_SIG: &str = concat!(
        "304402201c7bdd60539bed99aeaf62c204e9e9bb1eb5bbb4dc9de020248bed14c2704d8e",
        "022073fce45de8b534d62e061ec73d98a0d5720b2550533bf1aba228b5d8ae6d4037"
    );
    const PINNED_RS256_COSE: &str = concat!(
        "a401030339010020590100",
        "c1dcfef052854a6c76c5bed5522027c6d33bd6dbe2f885fd7659cfe72012d0c2",
        "fd1fa677f4975a4d9c7e78fd9b0b5761e0471b90ea421ac8aa7556ad94e2c85e",
        "ca173b9cccf8beb13fe1416457b9e928c0cb6b87b6c566826f3673d20d8acafc",
        "1870a6e902168ca75e326357fd9fe64b29c72484c1dd9bcb0123ee0e95416d5f",
        "5ddeb1661149866ecf72ee962c0a8e88b2d616aa5a52a06b922080cee1d3db48",
        "d4cf280eaaa7da4481fedd7748e0482fb139bac04a19ff6e5e4c7423c761ba5c",
        "f04c6f4190f74502faaee424780f2109fc3b0c64e8800989c74b6b634e4666fb",
        "8bc2d53039804fa06a5cab9e74330a5220e202cb5263681d8cfd05b3ce345b15",
        "2143010001"
    );
    const PINNED_RS256_SIG: &str = concat!(
        "bc6790c11f2ad368d8bf5c38fb730b91ae706fd66ad1d3fb750c29cf94c75f24",
        "bd6f805748d8bf8fb4784dd5363ab75663186c8411a544bfb48e71926d755a3c",
        "5e946b3f498b3c7941ac46cf89058daf48ebbd1dc085be545aca28b35b477399",
        "4a64fb236789355ea787d4016994572bda9316aa60ee395db70e094c4987f548",
        "4fe2d7b0f4ad5c7c42138c1ffd65fbc91246b8eb7475f9d27f86a34315fb85d6",
        "2959b5e023af761a3e8abcaaa84e3018fc8883cda97ebed887f578a29e1ae72a",
        "46eaa3e0f3e8a5ee1725e819e883ea6883f4cdbc30125f76f53252186cbf1f57",
        "f8352e6e20f190c7eee407734be3843d1840128d4d5f4780f24bb077270863cf"
    );
    /// `authenticatorData`: SHA-256 of "webmail.example.com", flags UP|UV
    /// (0x05), counter 7.
    const PINNED_AUTH_DATA: &str = concat!(
        "8c8f0509f93b667359101c45bc4fd8dc7bfa9ad5a5a1c01b7f82878118c227b2",
        "05",
        "00000007"
    );
    const PINNED_CLIENT_DATA: &[u8] = br#"{"type":"webauthn.get","challenge":"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk","origin":"https://webmail.example.com"}"#;

    /// L10: the pinned bytes verify, and each part changed by one bit does
    /// not. The COSE layouts are also checked against the encodings written
    /// out by hand from RFC 9052 and 9053 (EC2: kty 2, alg -7, crv 1, x, y;
    /// RSA: kty 3, alg -257 as `39 01 00`, n of 256 bytes, e 65537).
    #[test]
    fn pinned_es256_and_rs256_assertions_verify() {
        let ad = hex(PINNED_AUTH_DATA);
        assert_eq!(&ad[..32], sha256(b"webmail.example.com").as_slice());
        assert_eq!(&PINNED_ES256_COSE[..20], "a5010203262001215820");
        assert_eq!(PINNED_RS256_COSE.len(), 2 * (11 + 256 + 5));
        assert!(PINNED_RS256_COSE.ends_with("2143010001"));
        // The challenge in the client data is CH (32 bytes of 9).
        assert_eq!(challenge_of(PINNED_CLIENT_DATA), Some(CH));
        for (cose, algorithm, sig) in [
            (
                hex(PINNED_ES256_COSE),
                Algorithm::Es256,
                hex(PINNED_ES256_SIG),
            ),
            (
                hex(PINNED_RS256_COSE),
                Algorithm::Rs256,
                hex(PINNED_RS256_SIG),
            ),
        ] {
            let decoded = CoseKey::decode(&cose).unwrap();
            assert_eq!(decoded.algorithm(), algorithm);
            assert_eq!(decoded.check_usable(), Ok(()));
            let check = |cd: &[u8], ad: &[u8], sig: &[u8]| {
                verify_assertion(
                    &rp(),
                    &CH,
                    StoredKey {
                        public_key: &cose,
                        algorithm,
                    },
                    cd,
                    ad,
                    sig,
                )
            };
            let ok = check(PINNED_CLIENT_DATA, &ad, &sig).unwrap();
            assert_eq!(ok.sign_count, 7);
            assert!(!ok.backup_eligible && !ok.backup_state);
            let mut bad_sig = sig.clone();
            bad_sig[sig.len() - 1] ^= 1;
            assert_eq!(
                check(PINNED_CLIENT_DATA, &ad, &bad_sig),
                Err(Refusal::BadSignature)
            );
            let mut bad_ad = ad.clone();
            bad_ad[36] ^= 1; // counter 6: signed, so refused
            assert_eq!(
                check(PINNED_CLIENT_DATA, &bad_ad, &sig),
                Err(Refusal::BadSignature)
            );
            let mut other_origin = PINNED_CLIENT_DATA.to_vec();
            let at = other_origin.len() - 3; // inside "com"
            other_origin[at] = b'n';
            assert_eq!(check(&other_origin, &ad, &sig), Err(Refusal::WrongOrigin));
        }
    }

    /// L9: keys that could never verify are refused at registration.
    #[test]
    fn keys_that_can_never_verify_are_refused_at_registration() {
        // A P-256 "point" that is not on the curve (y changed by one bit).
        let good = Key::es256();
        let mut cose = good.cose();
        let last = cose.len() - 1;
        cose[last] ^= 1;
        let ad = auth_data("webmail.example.com", OK | FLAG_AT, 0, Some((&CRED, &cose)));
        let cd = client_data("webauthn.create", &CH, "https://webmail.example.com", "");
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &attestation(&ad)),
            Err(Refusal::UnsupportedAlgorithm)
        );
        // The real point passes.
        assert!(register(&good, OK).is_ok());
        // RSA: 256 bytes but only 2047 bits; an even modulus; exponent 1 or
        // even.
        let rsa = |n: Vec<u8>, e: Vec<u8>| CoseKey::Rs256 { n, e }.check_usable();
        let mut n = vec![0xffu8; 256];
        assert_eq!(rsa(n.clone(), vec![1, 0, 1]), Ok(()));
        n[0] = 0x7f;
        assert_eq!(
            rsa(n.clone(), vec![1, 0, 1]),
            Err(Refusal::UnsupportedAlgorithm)
        );
        n[0] = 0xff;
        n[255] = 0xfe;
        assert_eq!(
            rsa(n.clone(), vec![1, 0, 1]),
            Err(Refusal::UnsupportedAlgorithm)
        );
        n[255] = 0xff;
        assert_eq!(rsa(n.clone(), vec![1]), Err(Refusal::UnsupportedAlgorithm));
        assert_eq!(rsa(n, vec![1, 0, 0]), Err(Refusal::UnsupportedAlgorithm));
    }

    #[test]
    fn relying_party_from_public_origin() {
        let rp = RelyingParty::from_public_origin("https://WebMail.Example.com").unwrap();
        assert_eq!(rp.id, "webmail.example.com");
        assert_eq!(rp.origin, "https://webmail.example.com");
        let p = RelyingParty::from_public_origin("https://webmail.example.com:8443").unwrap();
        assert_eq!(p.origin, "https://webmail.example.com:8443");
        assert_eq!(p.id, "webmail.example.com");
        assert!(RelyingParty::from_public_origin("http://localhost:5173").is_some());
        for bad in [
            "http://webmail.example.com",
            "https://192.0.2.1",
            "https://[2001:db8::1]",
            "ftp://webmail.example.com",
            "not a url",
        ] {
            assert!(RelyingParty::from_public_origin(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn registration_and_assertion_for_every_algorithm() {
        for key in [Key::es256(), Key::eddsa(), Key::rs256()] {
            let reg = register(&key, OK | FLAG_BE).unwrap();
            assert_eq!(reg.algorithm, key.alg);
            assert_eq!(reg.credential_id, CRED);
            assert_eq!(reg.public_key, key.cose());
            assert!(reg.backup_eligible && !reg.backup_state);
            let a = assert_with(&key, &good_cd(), &good_ad(7), |_| {}).unwrap();
            assert_eq!(a.sign_count, 7);
        }
    }

    #[test]
    fn client_data_with_unknown_members_is_accepted() {
        // Chrome adds members such as this one on purpose.
        let key = Key::es256();
        let cd = client_data(
            "webauthn.get",
            &CH,
            "https://webmail.example.com",
            r#","crossOrigin":false,"other_keys_can_be_added_here":"x""#,
        );
        assert!(assert_with(&key, &cd, &good_ad(0), |_| {}).is_ok());
    }

    #[test]
    fn every_client_data_check_refuses() {
        let key = Key::es256();
        let ad = good_ad(1);
        let cases: Vec<(Vec<u8>, Refusal)> = vec![
            (
                client_data("webauthn.create", &CH, "https://webmail.example.com", ""),
                Refusal::WrongType,
            ),
            (
                client_data("webauthn.get", &[8u8; 32], "https://webmail.example.com", ""),
                Refusal::WrongChallenge,
            ),
            (
                client_data("webauthn.get", &[9u8; 16], "https://webmail.example.com", ""),
                Refusal::WrongChallenge,
            ),
            // Another port on the same host, another scheme, a parent domain.
            (
                client_data("webauthn.get", &CH, "https://webmail.example.com:8443", ""),
                Refusal::WrongOrigin,
            ),
            (
                client_data("webauthn.get", &CH, "http://webmail.example.com", ""),
                Refusal::WrongOrigin,
            ),
            (
                client_data("webauthn.get", &CH, "https://example.com", ""),
                Refusal::WrongOrigin,
            ),
            (
                client_data(
                    "webauthn.get",
                    &CH,
                    "https://webmail.example.com",
                    r#","crossOrigin":true"#,
                ),
                Refusal::CrossOrigin,
            ),
            (
                client_data(
                    "webauthn.get",
                    &CH,
                    "https://webmail.example.com",
                    r#","topOrigin":"https://evil.example""#,
                ),
                Refusal::CrossOrigin,
            ),
            (b"not json".to_vec(), Refusal::Malformed),
            (
                br#"{"type":"webauthn.get","type":"webauthn.get","challenge":"","origin":""}"#
                    .to_vec(),
                Refusal::Malformed,
            ),
            (
                br#"{"type":"webauthn.get","challenge":"CQkJ+Q==","origin":"https://webmail.example.com"}"#
                    .to_vec(),
                Refusal::Malformed,
            ),
            (vec![b' '; MAX_CLIENT_DATA + 1], Refusal::TooLarge),
        ];
        for (cd, want) in cases {
            assert_eq!(
                assert_with(&key, &cd, &ad, |_| {}),
                Err(want),
                "{}",
                String::from_utf8_lossy(&cd)
            );
        }
    }

    #[test]
    fn every_authenticator_data_check_refuses() {
        let key = Key::es256();
        let cd = good_cd();
        let wrong_rp = auth_data("example.com", OK, 1, None);
        assert_eq!(
            assert_with(&key, &cd, &wrong_rp, |_| {}),
            Err(Refusal::WrongRpId)
        );
        let no_uv = auth_data("webmail.example.com", FLAG_UP, 1, None);
        assert_eq!(
            assert_with(&key, &cd, &no_uv, |_| {}),
            Err(Refusal::UserNotVerified)
        );
        let not_present = auth_data("webmail.example.com", FLAG_UV, 1, None);
        assert_eq!(
            assert_with(&key, &cd, &not_present, |_| {}),
            Err(Refusal::UserNotPresent)
        );
        let bs_only = auth_data("webmail.example.com", OK | FLAG_BS, 1, None);
        assert_eq!(
            assert_with(&key, &cd, &bs_only, |_| {}),
            Err(Refusal::BadBackupFlags)
        );
        let mut trailing = good_ad(1);
        trailing.push(0);
        assert_eq!(
            assert_with(&key, &cd, &trailing, |_| {}),
            Err(Refusal::Malformed)
        );
        let truncated = good_ad(1)[..36].to_vec();
        assert_eq!(
            assert_with(&key, &cd, &truncated, |_| {}),
            Err(Refusal::Malformed)
        );
        let cose = key.cose();
        let with_cred = auth_data("webmail.example.com", OK | FLAG_AT, 1, Some((&CRED, &cose)));
        assert_eq!(
            assert_with(&key, &cd, &with_cred, |_| {}),
            Err(Refusal::UnexpectedCredentialData)
        );
        // Extensions are parsed and skipped; a non-map or truncated one refused.
        let mut ext = auth_data("webmail.example.com", OK | FLAG_ED, 1, None);
        let mut m = Vec::new();
        head(5, 1, &mut m);
        tstr("credProtect", &mut m);
        int(2, &mut m);
        ext.extend_from_slice(&m);
        assert!(assert_with(&key, &cd, &ext, |_| {}).is_ok());
        let mut bad_ext = auth_data("webmail.example.com", OK | FLAG_ED, 1, None);
        bad_ext.push(0x01);
        assert_eq!(
            assert_with(&key, &cd, &bad_ext, |_| {}),
            Err(Refusal::Malformed)
        );
        let mut big = good_ad(1);
        big.resize(MAX_AUTH_DATA + 1, 0);
        assert_eq!(assert_with(&key, &cd, &big, |_| {}), Err(Refusal::TooLarge));
    }

    #[test]
    fn bad_signatures_and_wrong_keys_are_refused() {
        for key in [Key::es256(), Key::eddsa(), Key::rs256()] {
            assert_eq!(
                assert_with(&key, &good_cd(), &good_ad(1), |s| {
                    let last = s.len() - 1;
                    s[last] ^= 1;
                }),
                Err(Refusal::BadSignature),
                "{:?}",
                key.alg
            );
            assert_eq!(
                assert_with(&key, &good_cd(), &good_ad(1), Vec::clear),
                Err(Refusal::BadSignature)
            );
            assert_eq!(
                assert_with(&key, &good_cd(), &good_ad(1), |s| s
                    .resize(MAX_SIGNATURE + 1, 0)),
                Err(Refusal::TooLarge)
            );
        }
        // A signature by another key of the same kind.
        let (a, b) = (Key::es256(), Key::es256());
        let cd = good_cd();
        let ad = good_ad(1);
        let mut msg = ad.clone();
        msg.extend_from_slice(&sha256(&cd));
        let sig = b.sign(&msg);
        let cose = a.cose();
        let stored = StoredKey {
            public_key: &cose,
            algorithm: Algorithm::Es256,
        };
        assert_eq!(
            verify_assertion(&rp(), &CH, stored, &cd, &ad, &sig),
            Err(Refusal::BadSignature)
        );
        // The stored algorithm must match the stored key.
        let mismatch = StoredKey {
            public_key: &cose,
            algorithm: Algorithm::EdDsa,
        };
        assert_eq!(
            verify_assertion(&rp(), &CH, mismatch, &cd, &ad, &a.sign(&msg)),
            Err(Refusal::UnsupportedAlgorithm)
        );
        // The signature covers clientDataJSON: another one does not verify.
        let other_cd = client_data(
            "webauthn.get",
            &CH,
            "https://webmail.example.com",
            r#","x":1"#,
        );
        assert_eq!(
            verify_assertion(&rp(), &CH, stored, &other_cd, &ad, &a.sign(&msg)),
            Err(Refusal::BadSignature)
        );
    }

    #[test]
    fn registration_checks() {
        let key = Key::es256();
        assert_eq!(register(&key, FLAG_UP), Err(Refusal::UserNotVerified));
        assert_eq!(register(&key, OK | FLAG_BS), Err(Refusal::BadBackupFlags));
        let cose = key.cose();
        let cd = client_data("webauthn.create", &CH, "https://webmail.example.com", "");
        // No attested credential data.
        let ad = auth_data("webmail.example.com", OK, 0, None);
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &attestation(&ad)),
            Err(Refusal::MissingCredentialData)
        );
        // Credential id sizes.
        for (len, want) in [(15usize, false), (16, true), (1023, true), (1024, false)] {
            let id = vec![1u8; len];
            let ad = auth_data("webmail.example.com", OK | FLAG_AT, 0, Some((&id, &cose)));
            let r = verify_registration(&rp(), &CH, &cd, &attestation(&ad));
            assert_eq!(r.is_ok(), want, "{len}: {r:?}");
            if !want {
                assert_eq!(r, Err(Refusal::CredentialIdSize));
            }
        }
        // The wrong type, challenge and origin.
        let ad = auth_data("webmail.example.com", OK | FLAG_AT, 0, Some((&CRED, &cose)));
        let get = client_data("webauthn.get", &CH, "https://webmail.example.com", "");
        assert_eq!(
            verify_registration(&rp(), &CH, &get, &attestation(&ad)),
            Err(Refusal::WrongType)
        );
        assert_eq!(
            verify_registration(&rp(), &[1u8; 32], &cd, &attestation(&ad)),
            Err(Refusal::WrongChallenge)
        );
        let other = client_data("webauthn.create", &CH, "https://other.example.com", "");
        assert_eq!(
            verify_registration(&rp(), &CH, &other, &attestation(&ad)),
            Err(Refusal::WrongOrigin)
        );
        let wrong_rp = auth_data("example.com", OK | FLAG_AT, 0, Some((&CRED, &cose)));
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &attestation(&wrong_rp)),
            Err(Refusal::WrongRpId)
        );
        // The attestation object: trailing bytes, a missing or extra member,
        // truncation, a size beyond the limit.
        let mut att = attestation(&ad);
        att.push(0);
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &att),
            Err(Refusal::Malformed)
        );
        let att = attestation(&ad);
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &att[..att.len() - 1]),
            Err(Refusal::Malformed)
        );
        let mut missing = Vec::new();
        head(5, 2, &mut missing);
        tstr("fmt", &mut missing);
        tstr("none", &mut missing);
        tstr("authData", &mut missing);
        bstr(&ad, &mut missing);
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &missing),
            Err(Refusal::Malformed)
        );
        let mut extra = Vec::new();
        head(5, 4, &mut extra);
        tstr("fmt", &mut extra);
        tstr("none", &mut extra);
        tstr("attStmt", &mut extra);
        head(5, 0, &mut extra);
        tstr("authData", &mut extra);
        bstr(&ad, &mut extra);
        tstr("x", &mut extra);
        int(1, &mut extra);
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &extra),
            Err(Refusal::Malformed)
        );
        assert_eq!(
            verify_registration(&rp(), &CH, &cd, &vec![0u8; MAX_ATTESTATION_OBJECT + 1]),
            Err(Refusal::TooLarge)
        );
    }

    #[test]
    fn cose_keys_are_strict() {
        // An unsupported curve, a compressed point, a short coordinate, a
        // text label, an unknown algorithm, a small RSA key.
        let mut p384 = Vec::new();
        head(5, 5, &mut p384);
        for (k, v) in [(1, 2), (3, -7), (-1, 2)] {
            int(k, &mut p384);
            int(v, &mut p384);
        }
        int(-2, &mut p384);
        bstr(&[1u8; 32], &mut p384);
        int(-3, &mut p384);
        bstr(&[1u8; 32], &mut p384);
        assert_eq!(CoseKey::decode(&p384), Err(Refusal::UnsupportedAlgorithm));

        let mut compressed = Vec::new();
        head(5, 5, &mut compressed);
        for (k, v) in [(1, 2), (3, -7), (-1, 1)] {
            int(k, &mut compressed);
            int(v, &mut compressed);
        }
        int(-2, &mut compressed);
        bstr(&[1u8; 32], &mut compressed);
        int(-3, &mut compressed);
        compressed.push(0xf5); // true
        assert_eq!(CoseKey::decode(&compressed), Err(Refusal::Malformed));

        let mut short = Vec::new();
        head(5, 5, &mut short);
        for (k, v) in [(1, 2), (3, -7), (-1, 1)] {
            int(k, &mut short);
            int(v, &mut short);
        }
        int(-2, &mut short);
        bstr(&[1u8; 31], &mut short);
        int(-3, &mut short);
        bstr(&[1u8; 32], &mut short);
        assert_eq!(CoseKey::decode(&short), Err(Refusal::Malformed));

        let mut text_label = Vec::new();
        head(5, 1, &mut text_label);
        tstr("kty", &mut text_label);
        int(2, &mut text_label);
        assert_eq!(CoseKey::decode(&text_label), Err(Refusal::Malformed));

        let mut ps256 = Vec::new();
        head(5, 2, &mut ps256);
        int(1, &mut ps256);
        int(3, &mut ps256);
        int(3, &mut ps256);
        int(-37, &mut ps256);
        assert_eq!(CoseKey::decode(&ps256), Err(Refusal::UnsupportedAlgorithm));

        let mut small_rsa = Vec::new();
        head(5, 4, &mut small_rsa);
        int(1, &mut small_rsa);
        int(3, &mut small_rsa);
        int(3, &mut small_rsa);
        int(-257, &mut small_rsa);
        int(-1, &mut small_rsa);
        bstr(&[0xc1u8; 128], &mut small_rsa);
        int(-2, &mut small_rsa);
        bstr(&[1, 0, 1], &mut small_rsa);
        assert_eq!(
            CoseKey::decode(&small_rsa),
            Err(Refusal::UnsupportedAlgorithm)
        );
        assert_eq!(
            CoseKey::decode(&vec![0u8; MAX_COSE_KEY + 1]),
            Err(Refusal::TooLarge)
        );
    }

    #[test]
    fn cbor_reader_is_strict() {
        use cbor::{decode_exact, decode_one, Item};
        assert_eq!(decode_exact(&[0x18, 0x2a]), Ok(Item::Uint(42)));
        assert_eq!(decode_exact(&[0x38, 0x29]).unwrap().as_int(), Some(-42));
        assert_eq!(decode_exact(&[0xf6]), Ok(Item::Null));
        // Indefinite lengths, tags, floats, reserved values, undefined.
        for bad in [
            vec![0x5f, 0x41, 0x00, 0xff],
            vec![0x9f, 0xff],
            vec![0xbf, 0xff],
            vec![0xc0, 0x00],
            vec![0xfa, 0, 0, 0, 0],
            vec![0x1c],
            vec![0xf7],
        ] {
            assert_eq!(decode_exact(&bad), Err(Refusal::Malformed), "{bad:x?}");
        }
        // Truncated items and lengths beyond the buffer.
        for bad in [
            vec![0x18],
            vec![0x42, 0x00],
            vec![0x82, 0x00],
            vec![0x5a, 0xff, 0xff, 0xff, 0xff],
        ] {
            assert_eq!(decode_exact(&bad), Err(Refusal::Malformed), "{bad:x?}");
        }
        // Invalid UTF-8 in a text string, duplicate map keys, trailing bytes.
        assert_eq!(decode_exact(&[0x62, 0xff, 0xfe]), Err(Refusal::Malformed));
        assert_eq!(
            decode_exact(&[0xa2, 0x01, 0x00, 0x01, 0x00]),
            Err(Refusal::Malformed)
        );
        assert_eq!(decode_exact(&[0x00, 0x00]), Err(Refusal::Malformed));
        assert_eq!(decode_one(&[0x00, 0x00]).unwrap().1, 1);
        // Nesting deeper than allowed.
        let mut deep = vec![0x81u8; cbor::MAX_DEPTH + 1];
        deep.push(0x00);
        assert_eq!(decode_exact(&deep), Err(Refusal::Malformed));
        let mut ok = vec![0x81u8; cbor::MAX_DEPTH];
        ok.push(0x00);
        assert!(decode_exact(&ok).is_ok());
        // Too many items.
        let mut many = Vec::new();
        head(4, (cbor::MAX_ITEMS + 1) as u64, &mut many);
        many.resize(many.len() + cbor::MAX_ITEMS + 1, 0x00);
        assert_eq!(decode_exact(&many), Err(Refusal::TooLarge));
    }

    #[test]
    fn counter_rule() {
        assert_eq!(check_counter(0, 0), CounterCheck::Accepted(None));
        assert_eq!(check_counter(0, 1), CounterCheck::Accepted(Some(1)));
        assert_eq!(check_counter(5, 6), CounterCheck::Accepted(Some(6)));
        assert_eq!(check_counter(5, 5), CounterCheck::Regressed);
        assert_eq!(check_counter(5, 4), CounterCheck::Regressed);
        assert_eq!(check_counter(5, 0), CounterCheck::Regressed);
        assert_eq!(
            check_counter(i64::from(u32::MAX) - 1, u32::MAX),
            CounterCheck::Accepted(Some(u32::MAX))
        );
    }

    #[test]
    fn challenge_of_reads_only_well_formed_answers() {
        assert_eq!(challenge_of(&good_cd()), Some(CH));
        assert_eq!(
            challenge_of(&client_data("webauthn.get", &[1u8; 16], "x", "")),
            None
        );
        assert_eq!(challenge_of(b"{}"), None);
    }
}
