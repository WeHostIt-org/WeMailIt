//! Server-side cryptography: the master key ring, encryption of stored secrets,
//! random tokens and keyed hashes.
//!
//! Everything here uses `ring` (already used by rustls in this workspace).
//!
//! # Master key
//!
//! One 256-bit master key protects stored secrets (SSO client secrets, the Mailcow API
//! key and, later, mailbox passwords). It comes from, in this order:
//!
//! 1. `WEMAILIT_SECRET_KEY`: the key as base64 (standard or URL-safe alphabet).
//! 2. `WEMAILIT_SECRET_KEY_FILE`: a file containing that base64 text.
//! 3. `<data dir>/secret.key`: generated on first start if missing, created with
//!    owner-only permissions (`0600`) on Unix.
//!
//! The master key is never used directly. Purpose-specific subkeys are derived with
//! HKDF-SHA256:
//!
//! | Info string | Use |
//! |---|---|
//! | `wemailit/v1/secrets/aes-256-gcm` | AES-256-GCM key for stored secrets |
//! | `wemailit/v1/csrf/hmac-sha256` | HMAC key that derives CSRF tokens from session tokens |
//! | `wemailit/v1/setup-code/hmac-sha256` | HMAC key for hashing the setup code |
//! | `wemailit/v1/key-id` | 8 bytes, hex encoded: the key id stored next to each ciphertext |
//!
//! # Rotation
//!
//! Each ciphertext records the id of the key that sealed it. Older keys can be given in
//! `WEMAILIT_SECRET_KEY_PREVIOUS` (or `..._PREVIOUS_FILE`); they are only used to
//! decrypt, and the server re-encrypts everything under the current key at start-up.
//! A ciphertext whose key id is not in the key ring stops the server from starting
//! rather than silently losing data.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use ring::{aead, digest, hkdf, hmac, rand::SecureRandom};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// Name of the generated key file inside the data directory.
pub const KEY_FILE_NAME: &str = "secret.key";

/// AEAD algorithm label stored with each ciphertext.
pub const SECRET_ALGORITHM: &str = "AES-256-GCM";

const HKDF_SALT: &[u8] = b"wemailit-master-key-v1";
const AAD_PREFIX: &[u8] = b"wemailit-secret-v1\0";

/// Fills a fresh array with cryptographically secure random bytes.
///
/// # Errors
///
/// Fails only if the operating system's random number generator fails.
pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    ring::rand::SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow!("system random number generator failed"))?;
    Ok(buf)
}

/// Encodes bytes as unpadded base64url.
pub fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let d = digest::digest(&digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// Constant-time equality of two byte strings (length is not secret).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// A bearer token handed to a client (session or setup cookie) and the hash under
/// which the server stores it. The server never stores the token itself.
pub struct Token {
    /// The token as sent to the client: 32 random bytes, base64url (43 characters).
    pub value: Zeroizing<String>,
    /// SHA-256 of [`Token::value`]; the database key.
    pub hash: [u8; 32],
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token([redacted])")
    }
}

impl Token {
    /// Generates a new random 256-bit token.
    ///
    /// # Errors
    ///
    /// Fails if the random number generator fails.
    pub fn generate() -> Result<Self> {
        let raw = Zeroizing::new(random_bytes::<32>()?);
        let value = Zeroizing::new(b64url(&*raw));
        let hash = hash_token(&value);
        Ok(Self { value, hash })
    }
}

/// The storage hash of a token received from a client.
///
/// Plain SHA-256 is enough: tokens carry 256 bits of entropy, so the hash cannot be
/// brute-forced, and it keeps sessions valid across master key rotation.
pub fn hash_token(token: &str) -> [u8; 32] {
    sha256(token.as_bytes())
}

/// What the AEAD produced for one stored secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed {
    /// Id of the key that sealed it.
    pub key_id: String,
    /// 96-bit random nonce.
    pub nonce: Vec<u8>,
    /// Ciphertext followed by the 128-bit tag.
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sealed")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// One master key and the subkeys derived from it.
pub struct MasterKey {
    id: String,
    aead: aead::LessSafeKey,
    csrf: hmac::Key,
    setup_code: hmac::Key,
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasterKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MasterKey {
    /// Derives the subkeys from 32 bytes of key material.
    ///
    /// # Errors
    ///
    /// Fails only if `ring` rejects the derivation, which does not happen for valid
    /// lengths.
    pub fn from_bytes(raw: &[u8; 32]) -> Result<Self> {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, HKDF_SALT).extract(raw);
        let err = |_| anyhow!("key derivation failed");

        let aead_key = aead::UnboundKey::from(
            prk.expand(&[b"wemailit/v1/secrets/aes-256-gcm"], &aead::AES_256_GCM)
                .map_err(err)?,
        );
        let csrf = hmac::Key::from(
            prk.expand(&[b"wemailit/v1/csrf/hmac-sha256"], hmac::HMAC_SHA256)
                .map_err(err)?,
        );
        let setup_code = hmac::Key::from(
            prk.expand(&[b"wemailit/v1/setup-code/hmac-sha256"], hmac::HMAC_SHA256)
                .map_err(err)?,
        );
        let mut id = [0u8; 8];
        prk.expand(&[b"wemailit/v1/key-id"], Len(8))
            .map_err(err)?
            .fill(&mut id)
            .map_err(err)?;
        Ok(Self {
            id: hex(&id),
            aead: aead::LessSafeKey::new(aead_key),
            csrf,
            setup_code,
        })
    }

    /// Parses base64 key text (surrounding whitespace ignored).
    ///
    /// # Errors
    ///
    /// Fails if the text is not base64 of exactly 32 bytes. The error never contains
    /// the text.
    pub fn from_base64(text: &str) -> Result<Self> {
        let text = text.trim();
        let decoded = Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(text))
                .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text))
                .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
                .map_err(|_| anyhow!("the key is not valid base64"))?,
        );
        let raw: Zeroizing<[u8; 32]> = Zeroizing::new(
            decoded
                .as_slice()
                .try_into()
                .map_err(|_| anyhow!("the key must be exactly 32 bytes (256 bits)"))?,
        );
        Self::from_bytes(&raw)
    }

    /// The key id recorded next to ciphertexts.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Where the current master key came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOrigin {
    /// `WEMAILIT_SECRET_KEY`.
    Environment,
    /// `WEMAILIT_SECRET_KEY_FILE`.
    File(PathBuf),
    /// The key file in the data directory, which already existed.
    DataDir(PathBuf),
    /// The key file in the data directory, generated during this start.
    Generated(PathBuf),
    /// Supplied in code (tests).
    Provided,
}

/// The current master key plus older keys kept for decryption only.
#[derive(Debug)]
pub struct Keyring {
    current: MasterKey,
    previous: Vec<MasterKey>,
    origin: KeyOrigin,
}

impl Keyring {
    /// A key ring with only `current`.
    pub fn new(current: MasterKey) -> Self {
        Self {
            current,
            previous: Vec::new(),
            origin: KeyOrigin::Provided,
        }
    }

    /// Adds keys that may still decrypt older ciphertexts.
    #[must_use]
    pub fn with_previous(mut self, previous: Vec<MasterKey>) -> Self {
        self.previous = previous;
        self
    }

    /// Loads the key ring from the environment (see the module docs), generating the
    /// key file in `data_dir` if no key is configured.
    ///
    /// # Errors
    ///
    /// Fails if a configured key is malformed, a key file cannot be read, both a key
    /// and a key file are set, or the generated key cannot be written.
    pub fn load(lookup: &impl Fn(&str) -> Option<String>, data_dir: &Path) -> Result<Self> {
        let inline = lookup("WEMAILIT_SECRET_KEY").filter(|v| !v.trim().is_empty());
        let file = lookup("WEMAILIT_SECRET_KEY_FILE").filter(|v| !v.trim().is_empty());
        let (current, origin) = match (inline, file) {
            (Some(_), Some(_)) => {
                bail!("set only one of WEMAILIT_SECRET_KEY and WEMAILIT_SECRET_KEY_FILE")
            }
            (Some(text), None) => (
                MasterKey::from_base64(&Zeroizing::new(text))
                    .context("WEMAILIT_SECRET_KEY is invalid")?,
                KeyOrigin::Environment,
            ),
            (None, Some(path)) => {
                let path = PathBuf::from(path);
                let text = read_key_file(&path)?;
                (
                    MasterKey::from_base64(&text)
                        .with_context(|| format!("the key in {} is invalid", path.display()))?,
                    KeyOrigin::File(path),
                )
            }
            (None, None) => load_or_generate(data_dir)?,
        };

        let mut previous = Vec::new();
        if let Some(list) = lookup("WEMAILIT_SECRET_KEY_PREVIOUS") {
            let list = Zeroizing::new(list);
            for item in list
                .split([',', ' ', '\n', '\r', '\t'])
                .filter(|s| !s.is_empty())
            {
                previous.push(
                    MasterKey::from_base64(item)
                        .context("a key in WEMAILIT_SECRET_KEY_PREVIOUS is invalid")?,
                );
            }
        }
        if let Some(path) = lookup("WEMAILIT_SECRET_KEY_PREVIOUS_FILE") {
            let text = read_key_file(Path::new(&path))?;
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                previous.push(
                    MasterKey::from_base64(line)
                        .with_context(|| format!("a key in {path} is invalid"))?,
                );
            }
        }
        previous.retain(|k| k.id != current.id);
        Ok(Self {
            current,
            previous,
            origin,
        })
    }

    /// Where the current key came from.
    pub fn origin(&self) -> &KeyOrigin {
        &self.origin
    }

    /// Id of the current key.
    pub fn current_id(&self) -> &str {
        &self.current.id
    }

    /// Whether `key_id` belongs to a key in this ring.
    pub fn knows(&self, key_id: &str) -> bool {
        self.find(key_id).is_some()
    }

    fn find(&self, key_id: &str) -> Option<&MasterKey> {
        std::iter::once(&self.current)
            .chain(self.previous.iter())
            .find(|k| k.id == key_id)
    }

    /// Encrypts `plaintext` under the current key. `name` identifies the slot the
    /// secret is stored in and is bound as associated data, so a ciphertext copied
    /// into another slot does not decrypt.
    ///
    /// # Errors
    ///
    /// Fails if the random number generator or the cipher fails.
    pub fn seal(&self, name: &str, plaintext: &[u8]) -> Result<Sealed> {
        let nonce = random_bytes::<12>()?;
        let mut buf = plaintext.to_vec();
        self.current
            .aead
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad(name)),
                &mut buf,
            )
            .map_err(|_| anyhow!("encryption failed"))?;
        Ok(Sealed {
            key_id: self.current.id.clone(),
            nonce: nonce.to_vec(),
            ciphertext: buf,
        })
    }

    /// Decrypts a secret sealed by [`Keyring::seal`] for slot `name`.
    ///
    /// # Errors
    ///
    /// Fails if the key id is unknown, or the ciphertext, nonce or slot name do not
    /// match (tampering, or a different key with the same id, which is negligible).
    pub fn open(&self, name: &str, sealed: &Sealed) -> Result<Zeroizing<Vec<u8>>> {
        let key = self.find(&sealed.key_id).ok_or_else(|| {
            anyhow!(
                "secret {name} was sealed with unknown key {}",
                sealed.key_id
            )
        })?;
        let nonce = aead::Nonce::try_assume_unique_for_key(&sealed.nonce)
            .map_err(|_| anyhow!("secret {name} has a malformed nonce"))?;
        let mut buf = Zeroizing::new(sealed.ciphertext.clone());
        let len = key
            .aead
            .open_in_place(nonce, aead::Aad::from(aad(name)), &mut buf)
            .map_err(|_| anyhow!("secret {name} failed to decrypt"))?
            .len();
        buf.truncate(len);
        Ok(buf)
    }

    /// The CSRF token for a session token. `purpose` separates session kinds
    /// (`b"session"`, `b"setup"`), so one token never validates for the other.
    pub fn csrf_token(&self, purpose: &[u8], session_token: &str) -> String {
        let mut ctx = hmac::Context::with_key(&self.current.csrf);
        ctx.update(purpose);
        ctx.update(&[0]);
        ctx.update(session_token.as_bytes());
        b64url(ctx.sign().as_ref())
    }

    /// Checks a CSRF token from a request header in constant time.
    pub fn verify_csrf(&self, purpose: &[u8], session_token: &str, presented: &str) -> bool {
        let expected = self.csrf_token(purpose, session_token);
        ct_eq(expected.as_bytes(), presented.as_bytes())
    }

    /// Keyed hash of a normalised setup code. Keyed so that a copy of the database
    /// alone does not allow guessing the code offline.
    pub fn setup_code_hash(&self, normalized_code: &str) -> Vec<u8> {
        hmac::sign(&self.current.setup_code, normalized_code.as_bytes())
            .as_ref()
            .to_vec()
    }
}

fn aad(name: &str) -> Vec<u8> {
    let mut v = AAD_PREFIX.to_vec();
    v.extend_from_slice(name.as_bytes());
    v
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn read_key_file(path: &Path) -> Result<Zeroizing<String>> {
    warn_if_shared(path);
    Ok(Zeroizing::new(std::fs::read_to_string(path).with_context(
        || format!("cannot read key file {}", path.display()),
    )?))
}

fn load_or_generate(data_dir: &Path) -> Result<(MasterKey, KeyOrigin)> {
    let path = data_dir.join(KEY_FILE_NAME);
    if path.exists() {
        let text = read_key_file(&path)?;
        let key = MasterKey::from_base64(&text)
            .with_context(|| format!("the key in {} is invalid", path.display()))?;
        return Ok((key, KeyOrigin::DataDir(path)));
    }
    let raw = Zeroizing::new(random_bytes::<32>()?);
    let text = Zeroizing::new(format!(
        "{}\n",
        base64::engine::general_purpose::STANDARD.encode(*raw)
    ));
    let mut file = create_private_file(&path)
        .with_context(|| format!("cannot create key file {}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .with_context(|| format!("cannot write key file {}", path.display()))?;
    Ok((MasterKey::from_bytes(&raw)?, KeyOrigin::Generated(path)))
}

/// Creates a new file that only the owner can read and write (`0600` on Unix). Fails
/// if the file exists. On Windows the file inherits the directory's ACL.
///
/// # Errors
///
/// Any I/O error from creating the file.
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

#[cfg(unix)]
fn warn_if_shared(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                "the secret key file is readable by other users; run chmod 600 on it"
            );
        }
    }
}

#[cfg(not(unix))]
fn warn_if_shared(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> MasterKey {
        MasterKey::from_bytes(&[byte; 32]).unwrap()
    }

    #[test]
    fn seal_open_round_trip_and_slot_binding() {
        let ring = Keyring::new(key(1));
        let sealed = ring.seal("sso/a/client_secret", b"s3cr3t").unwrap();
        assert_ne!(sealed.ciphertext, b"s3cr3t");
        assert_eq!(
            &*ring.open("sso/a/client_secret", &sealed).unwrap(),
            b"s3cr3t"
        );
        // Moving the ciphertext to another slot fails.
        assert!(ring.open("sso/b/client_secret", &sealed).is_err());
        // Tampering fails.
        let mut bad = sealed.clone();
        bad.ciphertext[0] ^= 1;
        assert!(ring.open("sso/a/client_secret", &bad).is_err());
        // Debug output hides everything but the key id.
        assert!(!format!("{sealed:?}").contains("ciphertext"));
    }

    #[test]
    fn previous_keys_decrypt_but_do_not_encrypt() {
        let old = Keyring::new(key(1));
        let sealed = old.seal("x", b"v").unwrap();
        let rotated = Keyring::new(key(2)).with_previous(vec![key(1)]);
        assert_eq!(&*rotated.open("x", &sealed).unwrap(), b"v");
        assert_ne!(rotated.seal("x", b"v").unwrap().key_id, sealed.key_id);
        assert!(Keyring::new(key(2)).open("x", &sealed).is_err());
    }

    #[test]
    fn base64_parsing_and_errors_do_not_echo_input() {
        let text = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let a = MasterKey::from_base64(&text).unwrap();
        assert_eq!(a.id(), key(7).id());
        let err = MasterKey::from_base64("c2hvcnQ=").unwrap_err().to_string();
        assert!(!err.contains("c2hvcnQ"), "{err}");
        assert!(MasterKey::from_base64("not base64 !!").is_err());
    }

    #[test]
    fn csrf_tokens_are_bound_to_purpose_and_token() {
        let ring = Keyring::new(key(3));
        let t = ring.csrf_token(b"session", "abc");
        assert!(ring.verify_csrf(b"session", "abc", &t));
        assert!(!ring.verify_csrf(b"setup", "abc", &t));
        assert!(!ring.verify_csrf(b"session", "abd", &t));
        assert!(!ring.verify_csrf(b"session", "abc", ""));
    }

    #[test]
    fn tokens_are_random_and_hashed() {
        let a = Token::generate().unwrap();
        let b = Token::generate().unwrap();
        assert_ne!(*a.value, *b.value);
        assert_eq!(a.value.len(), 43);
        assert_eq!(a.hash, hash_token(&a.value));
        assert_eq!(format!("{a:?}"), "Token([redacted])");
    }
}
