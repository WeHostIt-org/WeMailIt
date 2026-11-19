//! # wemailit-server
//!
//! Runs the WeMailIt engine behind an HTTP API and serves the built web client.
//! A browser cannot speak IMAP/SMTP, so the web client talks to this server, which
//! in turn uses `wemailit-core`.
//!
//! The binary lives in `main.rs`; everything testable lives here.
//!
//! ## Modules
//!
//! - [`api`]: the JSON API under `/api/v1`, route access classes, CSRF, handlers.
//! - [`store`]: the server's own SQLite database (users, sessions, settings, audit log).
//! - [`crypto`]: master key ring, encryption of stored secrets, tokens.
//! - [`password`]: Argon2id hashing and the password policy.
//! - [`settings`]: the configuration types and their validation.
//! - [`setup_code`]: the first-time setup code.
//! - [`throttle`]: sign-in and setup-code throttling.
//! - [`net`]: client IP resolution and trusted proxies.
//! - [`headers`]: security headers on every response.

pub mod api;
pub mod clock;
pub mod config;
pub mod crypto;
pub mod headers;
pub mod net;
pub mod password;
pub mod settings;
pub mod setup_code;
pub mod store;
pub mod throttle;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use tower_http::{
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};
use wemailit_core::Engine;

use crate::clock::Clock;
use crate::crypto::Keyring;
use crate::net::TrustedProxies;
use crate::password::Hasher;
use crate::setup_code::SetupCodeSink;
use crate::store::Db;
use crate::throttle::{Policies, Throttle};

/// How many Argon2 computations may run at once.
pub const HASH_CONCURRENCY: usize = 4;

/// Everything [`AppState::open`] needs besides the key ring.
#[derive(Clone)]
pub struct ServerOptions {
    /// Directory for the server database (and the generated key file).
    pub data_dir: PathBuf,
    /// Mark cookies `Secure` and send HSTS. Only `false` for local development.
    pub secure_cookies: bool,
    /// Reverse proxies whose `X-Forwarded-For` is believed.
    pub trusted_proxies: TrustedProxies,
    /// The public origin (`https://webmail.example.com`), if configured. Used for the
    /// cross-site request check instead of the `Host` header.
    pub public_origin: Option<String>,
    /// Time source.
    pub clock: Clock,
    /// Throttling numbers.
    pub throttle: Policies,
    /// Where new setup codes go.
    pub setup_code_sink: SetupCodeSink,
}

impl std::fmt::Debug for ServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerOptions")
            .field("data_dir", &self.data_dir)
            .field("secure_cookies", &self.secure_cookies)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("public_origin", &self.public_origin)
            .finish_non_exhaustive()
    }
}

impl ServerOptions {
    /// Defaults: secure cookies, no trusted proxies, system clock, default throttling,
    /// setup codes to the log.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            secure_cookies: true,
            trusted_proxies: TrustedProxies::default(),
            public_origin: None,
            clock: Clock::system(),
            throttle: Policies::default(),
            setup_code_sink: setup_code::log_sink(),
        }
    }
}

struct Inner {
    db: Db,
    keys: Keyring,
    hasher: Hasher,
    throttle: Throttle,
    clock: Clock,
    secure_cookies: bool,
    trusted_proxies: TrustedProxies,
    public_origin: Option<String>,
    setup_code_sink: SetupCodeSink,
    data_dir: PathBuf,
}

/// Shared state handed to request handlers.
#[derive(Clone)]
pub struct AppState {
    /// The mail engine.
    pub engine: Engine,
    inner: Arc<Inner>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("data_dir", &self.inner.data_dir)
            .finish_non_exhaustive()
    }
}

impl AppState {
    /// Opens the data directory and database, re-encrypts secrets sealed with older
    /// keys, and, if setup is incomplete, issues a fresh setup code.
    ///
    /// # Errors
    ///
    /// Fails if the data directory or database cannot be opened, or a stored secret was
    /// sealed with a key that is not in `keys`.
    pub fn open(options: ServerOptions, keys: Keyring) -> Result<Self> {
        create_data_dir(&options.data_dir)?;
        let db = Db::open(&options.data_dir)?;
        let now = options.clock.now();

        db.call_sync(|conn| rotate_secrets(conn, &keys, now))?;
        db.call_sync(|conn| store::purge_expired(conn, now))?;

        let state = Self {
            engine: Engine::default(),
            inner: Arc::new(Inner {
                db,
                hasher: Hasher::new(HASH_CONCURRENCY)?,
                keys,
                throttle: Throttle::new(options.throttle),
                clock: options.clock,
                secure_cookies: options.secure_cookies,
                trusted_proxies: options.trusted_proxies,
                public_origin: options.public_origin,
                setup_code_sink: options.setup_code_sink,
                data_dir: options.data_dir,
            }),
        };

        let completed = state.db().call_sync(|c| store::setup_completed(c))?;
        if completed {
            tracing::info!("setup is complete");
        } else {
            let code = setup_code::generate()?;
            let normalized =
                setup_code::normalize(&code).context("generated setup code failed to normalise")?;
            let hash = state.keys().setup_code_hash(&normalized);
            state
                .db()
                .call_sync(|c| store::set_setup_code(c, &hash, now))?;
            tracing::info!("this server has not been set up yet; open it in a browser to start");
            state.announce_setup_code(&code);
        }
        Ok(state)
    }

    /// The server database.
    pub fn db(&self) -> &Db {
        &self.inner.db
    }

    /// The key ring.
    pub fn keys(&self) -> &Keyring {
        &self.inner.keys
    }

    /// Password hasher.
    pub fn hasher(&self) -> &Hasher {
        &self.inner.hasher
    }

    /// Throttle state.
    pub fn throttle(&self) -> &Throttle {
        &self.inner.throttle
    }

    /// Time source.
    pub fn clock(&self) -> &Clock {
        &self.inner.clock
    }

    /// Whether cookies are `Secure` (and HSTS is sent).
    pub fn secure_cookies(&self) -> bool {
        self.inner.secure_cookies
    }

    /// Trusted reverse proxies.
    pub fn trusted_proxies(&self) -> &TrustedProxies {
        &self.inner.trusted_proxies
    }

    /// The configured public origin.
    pub fn public_origin(&self) -> Option<&str> {
        self.inner.public_origin.as_deref()
    }

    /// Hands a new setup code to the sink (the log, by default).
    pub fn announce_setup_code(&self, code: &str) {
        (self.inner.setup_code_sink)(code);
    }
}

/// Creates the data directory if it is missing: owner-only (`0700`) on Unix, with a
/// `.gitignore` that ignores everything in it, so a development data directory inside
/// a checkout (the default `data`) cannot be committed by accident.
///
/// # Errors
///
/// Fails if the directory cannot be created or restricted.
pub fn create_data_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create data directory {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("cannot restrict permissions of {}", dir.display()))?;
    }
    // Best effort: the directory works without it.
    let _ = std::fs::write(
        dir.join(".gitignore"),
        "# WeMailIt server data (database and master key): never commit.\n*\n",
    );
    Ok(())
}

/// Refuses to start if a secret was sealed with an unknown key; re-seals secrets
/// sealed with a previous key under the current one.
fn rotate_secrets(conn: &mut rusqlite::Connection, keys: &Keyring, now: i64) -> Result<()> {
    let all = store::secret_key_ids(conn)?;
    let unknown: Vec<&str> = all
        .iter()
        .filter(|(_, id)| !keys.knows(id))
        .map(|(_, id)| id.as_str())
        .collect();
    anyhow::ensure!(
        unknown.is_empty(),
        "stored secrets were encrypted with key id(s) {unknown:?}, which are not configured. \
         Set WEMAILIT_SECRET_KEY to the key used before, or list it in WEMAILIT_SECRET_KEY_PREVIOUS."
    );
    let stale: Vec<String> = all
        .into_iter()
        .filter(|(_, id)| id != keys.current_id())
        .map(|(name, _)| name)
        .collect();
    if stale.is_empty() {
        return Ok(());
    }
    let tx = store::write_tx(conn)?;
    for name in &stale {
        if let Some(sealed) = store::get_secret(&tx, name)? {
            let plain = keys.open(name, &sealed)?;
            store::put_secret(&tx, name, &keys.seal(name, &plain)?, now)?;
        }
    }
    store::audit(
        &tx,
        &store::NewAudit {
            actor_user_id: None,
            actor: "system",
            action: "secrets.reencrypted",
            client_ip: None,
            details: serde_json::json!({ "count": stale.len(), "keyId": keys.current_id() }),
        },
        now,
    )?;
    tx.commit()?;
    tracing::info!(
        count = stale.len(),
        key_id = keys.current_id(),
        "re-encrypted stored secrets under the current key"
    );
    Ok(())
}

/// Builds the application router.
///
/// - `/api/v1/...` is the JSON API (see [`api::ApiDoc`]).
/// - Everything else is served from `web_dir`; unknown paths fall back to
///   `index.html` so client-side routing works.
/// - Every response carries the security headers from [`headers`].
pub fn app(state: &AppState, web_dir: &Path) -> Router {
    let spa = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    let secure = state.secure_cookies();

    Router::new()
        .nest("/api/v1", api::router(state))
        .fallback_service(spa)
        .layer(axum::middleware::from_fn(move |req, next| {
            headers::security_headers(secure, req, next)
        }))
        .layer(TraceLayer::new_for_http())
}
