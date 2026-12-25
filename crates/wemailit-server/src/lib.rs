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
//! - [`mail`]: the mail engine inside the server: its store, the encrypted mail
//!   password store, owners and the connect policy.
//! - [`mailcow_control`]: Mailcow as the People page sees it (status, mailboxes,
//!   block or allow mailbox sign-in), served by the adapter over [`mailcow`].
//! - [`background`]: background mail sync for people who use WeMailIt now.
//! - [`store`]: the server's own data in PostgreSQL (users, sessions, settings, audit
//!   log); [`store_pg_schema`] makes its tables, [`legacy_sqlite`] describes the old
//!   SQLite file and [`import`] carries an old `server.db` over at start.
//! - [`crypto`]: master key ring, encryption of stored secrets, tokens.
//! - [`password`]: Argon2id hashing and the password policy.
//! - [`settings`]: the configuration types and their validation.
//! - [`setup_code`]: the first-time setup code.
//! - [`throttle`]: sign-in and setup-code throttling.
//! - [`two_step`]: two-step verification (codes, recovery codes, who must use it).
//! - [`net`]: client IP resolution and trusted proxies.
//! - [`oidc`]: single sign-on (`OpenID` Connect): the vetted HTTPS client, discovery,
//!   signing keys, ID token validation and sign-ins in progress.
//! - [`mailcow`]: Mailcow control (Administration · Mailcow): the vetted HTTPS
//!   client to Mailcow's API with fixed add/edit/get routes (no delete), the
//!   refused-key guard, its settings and what People calls.
//! - [`headers`]: security headers on every response.
//! - [`serve`]: the connection loop (header timeout, connection cap).

pub mod api;
pub mod background;
pub mod clock;
pub mod config;
pub mod crypto;
pub mod headers;
pub mod import;
pub mod later;
pub mod legacy_sqlite;
pub mod mail;
pub mod mailcow;
pub mod mailcow_control;
pub mod net;
pub mod oidc;
pub mod password;
pub mod serve;
pub mod settings;
pub mod setup_code;
pub mod store;
pub mod store_pg_schema;
pub mod throttle;
pub mod two_step;
pub mod webauthn;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;

use std::collections::HashSet;
use std::sync::Mutex;

use anyhow::{Context, Result};
use axum::{http::StatusCode, Router};
use tower_http::{
    classify::ServerErrorsFailureClass,
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};
use wemailit_core::{Engine, EngineOptions, StoreLocation};

use crate::clock::Clock;
use crate::crypto::Keyring;
use crate::mail::{MailOptions, MailSecrets};
use crate::net::TrustedProxies;
use crate::password::{HashLimits, Hasher};
use crate::setup_code::SetupCodeSink;
use crate::store::{AuditLimits, Db};
use crate::throttle::{Policies, Throttle};

/// Everything [`AppState::open`] needs besides the key ring.
#[derive(Clone)]
pub struct ServerOptions {
    /// Directory for the generated key file (and where an old `server.db` or
    /// `mail.db` is looked for).
    pub data_dir: PathBuf,
    /// The PostgreSQL database and schema of the server's own data.
    pub database: wemailit_sql::PgConfig,
    /// The schema of the mail engine's store in the same database (default
    /// [`wemailit_core::DEFAULT_MAIL_SCHEMA`]); never the schema of
    /// `database`. The engine connects with `database`'s settings and this
    /// schema.
    pub mail_schema: String,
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
    /// Password hashing lanes.
    pub hash_limits: HashLimits,
    /// Audit log size and age limits.
    pub audit_limits: AuditLimits,
    /// Mail engine limits and Mailbox Login check limits.
    pub mail: MailOptions,
    /// Single sign-on limits.
    pub sso: oidc::OidcOptions,
    /// A stand-in for the Mailcow control People uses (tests only). `None`,
    /// the default: the connection saved on Administration · Mailcow, through
    /// [`mailcow::people::PeopleMailcow`].
    pub people_mailcow: Option<Arc<dyn mailcow_control::MailcowControl>>,
    /// How long Mailcow may take, per call and per request.
    pub mailcow_limits: mailcow_control::MailcowLimits,
    /// The administrator's settings for importing the old `server.db` and
    /// `mail.db` at start (`WEMAILIT_IMPORT_WITHOUT`,
    /// `WEMAILIT_IMPORT_SQLITE_MINUTES`).
    pub import: import::StartOptions,
}

impl std::fmt::Debug for ServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerOptions")
            .field("data_dir", &self.data_dir)
            .field("database", &self.database)
            .field("mail_schema", &self.mail_schema)
            .field("secure_cookies", &self.secure_cookies)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("public_origin", &self.public_origin)
            .finish_non_exhaustive()
    }
}

impl ServerOptions {
    /// Defaults: secure cookies, no trusted proxies, system clock, default throttling,
    /// setup codes to the log, the mail store in the schema
    /// [`wemailit_core::DEFAULT_MAIL_SCHEMA`]. `database` must name the schema
    /// (see [`store::DEFAULT_SCHEMA`]).
    pub fn new(data_dir: impl Into<PathBuf>, database: wemailit_sql::PgConfig) -> Self {
        Self {
            data_dir: data_dir.into(),
            database,
            mail_schema: wemailit_core::DEFAULT_MAIL_SCHEMA.to_owned(),
            secure_cookies: true,
            trusted_proxies: TrustedProxies::default(),
            public_origin: None,
            clock: Clock::system(),
            throttle: Policies::default(),
            setup_code_sink: setup_code::log_sink(),
            hash_limits: HashLimits::default(),
            audit_limits: AuditLimits::default(),
            mail: MailOptions::default(),
            sso: oidc::OidcOptions::default(),
            people_mailcow: None,
            mailcow_limits: mailcow_control::MailcowLimits::default(),
            import: import::StartOptions::default(),
        }
    }

    /// The mail store's connection settings: `database`'s (server, database,
    /// role, password, TLS) with the schema [`Self::mail_schema`].
    pub fn mail_database(&self) -> wemailit_sql::PgConfig {
        self.database.clone().with_schema(&self.mail_schema)
    }
}

struct Inner {
    db: Db,
    keys: Arc<Keyring>,
    /// The mail engine. Private: request handlers reach mail only through the
    /// owner-scoped handle the mail access guard builds (see `api::mail`).
    engine: Engine,
    /// Permits for Mailbox Login password checks.
    mailbox_checks: tokio::sync::Semaphore,
    /// Mailbox Login checks running or waiting, per client address throttle key.
    mailbox_clients: Mutex<std::collections::HashMap<String, usize>>,
    mail_options: MailOptions,
    /// One sync at a time per owner, pressed or in the background.
    sync_slots: wemailit_core::background::SyncSlots<String, api::mail::SharedSyncResult>,
    /// Background sync while it runs: where Syncs that worked are reported,
    /// what it publishes for the mail window, and its interval.
    background: Mutex<Option<background::Running>>,
    /// The sessions with a mail window open now ([`background::OpenWindows`]).
    open_windows: Mutex<background::OpenWindows>,
    /// Users with a send request in progress (one at a time per person).
    sending: Mutex<HashSet<i64>>,
    /// Mail owners whose own mailbox link is being changed (see `api::links`).
    linking_mailbox: Arc<Mutex<HashSet<String>>>,
    /// Attachment downloads in progress, per user (see `api::mail`).
    downloading: Mutex<std::collections::HashMap<i64, usize>>,
    /// Picture lists being worked out, per user (see `api::mail_pictures`).
    listing_pictures: Mutex<std::collections::HashMap<i64, usize>>,
    /// Server-wide permits for picture lists being worked out.
    picture_list_permits: Arc<tokio::sync::Semaphore>,
    /// Mail searches in progress, per user (see `api::mail`).
    searching: Mutex<std::collections::HashMap<i64, usize>>,
    /// Mail actions (flags, moves) in progress, per user (see `api::mail_actions`).
    acting: Mutex<std::collections::HashMap<i64, usize>>,
    /// Server-wide permits for mail actions in progress.
    action_permits: Arc<tokio::sync::Semaphore>,
    /// Server-wide permits for attachment downloads in progress.
    download_permits: Arc<tokio::sync::Semaphore>,
    /// Server-wide permits for send requests in progress.
    send_permits: Arc<tokio::sync::Semaphore>,
    /// Server-wide permits for mail searches in progress.
    search_permits: Arc<tokio::sync::Semaphore>,
    /// Sent-copy outcomes by idempotency key (see `api::send`).
    sent_copies: Mutex<api::send::SentCopyRegistry>,
    /// Mailbox Login "add the mailbox automatically" waiting for the second step.
    deferred_mailboxes: api::two_step::DeferredMailboxes,
    /// Passkey and security key challenges waiting for their answer.
    passkey_challenges: api::passkeys::Challenges,
    /// Single sign-on: sign-ins in progress, cached provider documents, client.
    oidc: oidc::Oidc,
    /// Mailcow control: transport, refused-key guard, link throttle.
    mailcow: mailcow::Runtime,
    /// A stand-in for People's Mailcow control (tests), see
    /// [`ServerOptions::people_mailcow`].
    people_mailcow: Option<Arc<dyn mailcow_control::MailcowControl>>,
    /// How long Mailcow may take.
    mailcow_limits: mailcow_control::MailcowLimits,
    /// One Mailcow change at a time per person.
    mailcow_person_locks: mailcow_control::PersonLocks,
    /// People's Mailcow changes that run on after their request.
    mailcow_change_tasks: mailcow_control::ChangeTasks,
    hasher: Hasher,
    throttle: Throttle,
    clock: Clock,
    secure_cookies: bool,
    trusted_proxies: TrustedProxies,
    public_origin: Option<String>,
    setup_code_sink: SetupCodeSink,
    data_dir: PathBuf,
    untrusted_proxy_seen: AtomicBool,
    setup_code_paused_until: AtomicI64,
    /// Setup sessions (token hashes) with a Detect Settings running.
    setup_detections: Arc<Mutex<HashSet<[u8; 32]>>>,
}

/// Most Detect Settings running at once, server-wide.
pub const MAX_SETUP_DETECTIONS: usize = 2;

/// A running Detect Settings of one setup session; ends its claim when
/// dropped.
#[derive(Debug)]
pub struct DetectionClaim {
    running: Arc<Mutex<HashSet<[u8; 32]>>>,
    session: [u8; 32],
}

impl Drop for DetectionClaim {
    fn drop(&mut self) {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
    }
}

/// Shared state handed to request handlers.
#[derive(Clone)]
pub struct AppState {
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
    #[allow(clippy::too_many_lines)] // the start-up steps in their order
    pub fn open(options: ServerOptions, keys: Keyring) -> Result<Self> {
        create_data_dir(&options.data_dir)?;
        let mail_database = check_mail_store_before_start(&options)?;
        let now = options.clock.now();
        // A link or an unreadable path at `mail.db` stops the start here,
        // before the `server.db` import below commits and renames its file.
        import::mail::check_paths(&options.data_dir)?;
        // Both old files together, before either import commits: only one
        // of them next to empty stores refuses to start (the other would be
        // set up empty and could never be imported later), unless
        // WEMAILIT_IMPORT_WITHOUT names the missing one.
        import::check_old_files(
            &options.data_dir,
            &options.database,
            &mail_database,
            &options.import,
        )?;
        let mut server_import = import::server::ImportOptions::default();
        let mut mail_import = import::mail::ImportOptions::default();
        if let Some(time) = options.import.sqlite_time() {
            server_import.limits.sqlite_time = time;
            mail_import.limits.sqlite_time = time;
        }
        // Before anything else touches the schema: an old `server.db` next
        // to an empty schema is imported, or the server refuses to start
        // (never a fresh setup next to data that is not imported). A schema
        // already in use without an import of the file keeps its data and the
        // file is ignored with a warning; one holding an import of another
        // state of the file refuses to start (the operator chooses).
        import::server::import_at_start(&options.data_dir, &options.database, now, &server_import)?;
        let db = Db::open_with(&options.database, options.audit_limits)?;
        import::server::remind(&db, &options.data_dir, now);
        // Then the old mail store, before the engine opens (and would set up)
        // its schema: an old `mail.db` next to an empty mail schema is
        // imported, or the server refuses to start (the `server.db` import
        // above stays committed either way). A mail schema in use without an
        // import of the file keeps its mail and the file is ignored with a
        // warning; one holding an import of another state of the file
        // refuses to start.
        import::mail::import_at_start(&options.data_dir, &mail_database, now, &mail_import)?;
        import::mail::remind(&options.data_dir, now);

        db.call_sync(|conn| rotate_secrets(conn, &keys, now))?;
        // Inside the write lock: another process on the same schema must not
        // see these deletes half done (or change a row they decide on).
        db.call_sync(|conn| {
            let tx = store::write_tx(conn)?;
            store::purge_expired(&tx, now)?;
            store::prune_audit(&tx, now)?;
            Ok(tx.commit()?)
        })?;

        let keys = Arc::new(keys);
        let policy = db.call_sync(|c| mail::stored_connect_policy(c))?;
        let mail_store = format!(
            "the PostgreSQL schema \"{}\" ({})",
            options.mail_schema,
            mail_database.redacted()
        );
        // Test builds only: a test that needs a store written by the SQLite
        // engine may open one instead (always PostgreSQL in a release build).
        let mut engine_options = EngineOptions::new(
            options
                .mail
                .test_hooks
                .store_location(StoreLocation::Postgres(mail_database)),
            Arc::new(MailSecrets::new(
                db.clone(),
                keys.clone(),
                options.clock.clone(),
            )),
        );
        engine_options.limits = options.mail.limits.clone();
        engine_options.policy = policy;
        engine_options.html_worker = options.mail.html_worker.clone();
        engine_options.picture_deny = options.mail.picture_deny.clone();
        engine_options.test_hooks = options.mail.test_hooks.clone();
        // Test builds only: the engine's test hooks (never in a release build) may
        // trust a test certificate; the single sign-on client uses the same.
        let sso_tls = options.mail.test_hooks.tls_client_config();
        // Opens (creates, migrates) the store now, on a thread of its own, and
        // takes the schema's one-engine lock: the state, and so every route
        // (`/health` included), exists only once the mail store is open. The
        // connection's errors never carry the password or the database's own
        // message (the adapter's rule).
        let engine = Engine::open(engine_options)
            .with_context(|| format!("cannot open the mail store in {mail_store}"))?;
        tracing::info!(schema = %options.mail_schema, "mail store opened");

        let state = Self {
            inner: Arc::new(Inner {
                db,
                hasher: Hasher::new(options.hash_limits)?,
                keys,
                engine,
                mailbox_checks: tokio::sync::Semaphore::new(options.mail.verify_concurrency.max(1)),
                download_permits: Arc::new(tokio::sync::Semaphore::new(
                    options.mail.download_concurrency.max(1),
                )),
                send_permits: Arc::new(tokio::sync::Semaphore::new(
                    options.mail.send_concurrency.max(1),
                )),
                search_permits: Arc::new(tokio::sync::Semaphore::new(mail::SEARCHES_SERVER_WIDE)),
                mailbox_clients: Mutex::new(std::collections::HashMap::new()),
                mail_options: options.mail,
                sync_slots: wemailit_core::background::SyncSlots::new(),
                background: Mutex::new(None),
                open_windows: Mutex::new(background::OpenWindows::default()),
                sending: Mutex::new(HashSet::new()),
                linking_mailbox: Arc::default(),
                downloading: Mutex::new(std::collections::HashMap::new()),
                listing_pictures: Mutex::new(std::collections::HashMap::new()),
                picture_list_permits: Arc::new(tokio::sync::Semaphore::new(
                    mail::PICTURE_LISTS_SERVER_WIDE,
                )),
                searching: Mutex::new(std::collections::HashMap::new()),
                acting: Mutex::new(std::collections::HashMap::new()),
                action_permits: Arc::new(tokio::sync::Semaphore::new(mail::ACTIONS_SERVER_WIDE)),
                sent_copies: Mutex::new(api::send::SentCopyRegistry::default()),
                deferred_mailboxes: api::two_step::DeferredMailboxes::default(),
                passkey_challenges: api::passkeys::Challenges::default(),
                mailcow: mailcow::Runtime::new(sso_tls.clone()),
                oidc: oidc::Oidc::new(options.sso, sso_tls),
                people_mailcow: options.people_mailcow,
                mailcow_limits: options.mailcow_limits,
                mailcow_person_locks: mailcow_control::PersonLocks::default(),
                mailcow_change_tasks: mailcow_control::ChangeTasks::default(),
                throttle: Throttle::new(options.throttle),
                clock: options.clock,
                secure_cookies: options.secure_cookies,
                trusted_proxies: options.trusted_proxies,
                public_origin: options.public_origin,
                setup_code_sink: options.setup_code_sink,
                data_dir: options.data_dir,
                untrusted_proxy_seen: AtomicBool::new(false),
                setup_code_paused_until: AtomicI64::new(0),
                setup_detections: Arc::new(Mutex::new(HashSet::new())),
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
            state.db().call_sync(|c| {
                let tx = store::write_tx(c)?;
                store::set_setup_code(&tx, &hash, now)?;
                Ok(tx.commit()?)
            })?;
            tracing::info!("this server has not been set up yet; open it in a browser to start");
            state.announce_setup_code(&code);
        }
        // Passkeys made for another address are kept, but their sessions end
        // and the log says so (design/mockups/passkeys.html, D4).
        let rp_id = api::passkeys::relying_party(&state).map(|rp| rp.id);
        state.db().call_sync(move |c| {
            let tx = store::write_tx(c)?;
            api::passkeys::sweep_old_address(&tx, rp_id.as_deref())?;
            Ok(tx.commit()?)
        })?;
        Ok(state)
    }

    /// Mailcow control as People sees it: the adapter over the connection
    /// saved on Administration · Mailcow (or the stand-in a test put in its
    /// place). `actor` is the administrator who acts (needed for a change).
    pub fn people_mailcow(
        &self,
        actor: Option<mailcow::Actor>,
    ) -> Arc<dyn mailcow_control::MailcowControl> {
        match &self.inner.people_mailcow {
            Some(m) => m.clone(),
            None => Arc::new(mailcow::people::PeopleMailcow::new(self.clone(), actor)),
        }
    }

    /// A new budget for the Mailcow calls of one request.
    pub fn mailcow_budget(&self) -> mailcow_control::Budget {
        mailcow_control::Budget::start(self.inner.mailcow_limits)
    }

    /// One Mailcow change at a time per person.
    pub fn mailcow_person_locks(&self) -> &mailcow_control::PersonLocks {
        &self.inner.mailcow_person_locks
    }

    /// How long Mailcow may take.
    pub fn mailcow_limits(&self) -> mailcow_control::MailcowLimits {
        self.inner.mailcow_limits
    }

    /// People's Mailcow changes: each runs as its own task, so a request that is
    /// cut off (its time limit, or the client went away) cannot stop a change
    /// that may have been sent before its outcome is recorded.
    pub fn mailcow_change_tasks(&self) -> &mailcow_control::ChangeTasks {
        &self.inner.mailcow_change_tasks
    }

    /// At shutdown, after the last request: waits up to `within` for People's
    /// Mailcow changes still running to record their outcome. `false` when some
    /// did not finish in time: they are then abandoned, and the person stays
    /// "asked, outcome not known" (with Try Again), as written before Mailcow
    /// was asked.
    pub async fn finish_mailcow_changes(&self, within: std::time::Duration) -> bool {
        self.inner.mailcow_change_tasks.finish(within).await
    }

    /// The server database.
    pub fn db(&self) -> &Db {
        &self.inner.db
    }

    /// The key ring.
    pub fn keys(&self) -> &Keyring {
        &self.inner.keys
    }

    /// Mailcow control's runtime (transport, guard and the per-mailbox locks).
    pub fn mailcow(&self) -> &mailcow::Runtime {
        &self.inner.mailcow
    }

    /// The mail engine. Crate-private on purpose: handlers get an owner-scoped
    /// handle from the mail access guard instead.
    pub(crate) fn engine(&self) -> &Engine {
        &self.inner.engine
    }

    /// Permits for Mailbox Login password checks.
    pub(crate) fn mailbox_checks(&self) -> &tokio::sync::Semaphore {
        &self.inner.mailbox_checks
    }

    /// Mailbox Login checks running or waiting, per client address throttle key.
    pub(crate) fn mailbox_clients(&self) -> &Mutex<std::collections::HashMap<String, usize>> {
        &self.inner.mailbox_clients
    }

    /// Mail engine and Mailbox Login options.
    pub(crate) fn mail_options(&self) -> &MailOptions {
        &self.inner.mail_options
    }

    /// The owners' sync slots (pressed and background syncs).
    pub(crate) fn sync_slots(
        &self,
    ) -> &wemailit_core::background::SyncSlots<String, api::mail::SharedSyncResult> {
        &self.inner.sync_slots
    }

    /// A Sync of `account` that person `user` pressed worked (for the
    /// background sync schedule, if it runs).
    pub(crate) fn report_manual_sync(&self, user: i64, account: wemailit_core::AccountId) {
        if let Some(running) = self
            .inner
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            running.manual.synced(background::Key { user, account });
        }
    }

    /// Background sync as it runs now (`None` when it does not): its
    /// interval and what it publishes for the mail window.
    pub(crate) fn background_status(&self) -> Option<background::Running> {
        self.inner
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|r| !r.manual.is_closed())
            .cloned()
    }

    /// The session `hash` has a mail window open and visible (it asked the
    /// sync status). When it had none a moment ago, background sync reads its
    /// people again at once, so their mail syncs and is watched from now on
    /// rather than from the next refresh.
    pub(crate) fn note_open_window(&self, hash: [u8; 32]) {
        let opened = self
            .inner
            .open_windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(hash, self.inner.clock.now());
        if opened {
            if let Some(running) = self.background_status() {
                running.manual.refresh();
            }
        }
    }

    /// The sessions with a mail window open now.
    pub(crate) fn open_windows(&self) -> HashSet<[u8; 32]> {
        self.inner
            .open_windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .open(self.inner.clock.now())
    }

    /// Drops the pictures Load Images keeps for the person with public id
    /// `public_id` (and the documents made with them) when a session of
    /// theirs signs out: the cheap hook there is. Other sessions of theirs
    /// then show the message with images blocked until Load Images again.
    pub(crate) fn forget_loaded_images_of(&self, public_id: &str) {
        if let Ok(owner) = mail::owner_of(public_id) {
            self.inner.engine.forget_loaded_images(&owner);
        }
    }

    /// Ends the running background sync of the person with public id
    /// `public_id`, if any (it is tried again later, when it is checked from
    /// the start): when they sign out, and when Mailbox Login stores a new
    /// mailbox password for them (the running sync started with the old one;
    /// a Sync that joined it then runs itself).
    pub(crate) fn stop_background_sync_of(&self, public_id: &str) {
        if let Ok(owner) = mail::owner_of(public_id) {
            self.inner
                .sync_slots
                .stop_background(&owner.as_str().to_owned());
        }
        // Their accounts are read again at once: Inbox watchers of accounts
        // no longer reached end now, not at the next refresh.
        if let Some(running) = self
            .inner
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            running.manual.refresh();
        }
    }

    /// Whether a sync (pressed or in the background) of the person with public
    /// id `public_id` runs now (tests).
    #[doc(hidden)]
    pub fn sync_running_for(&self, public_id: &str) -> bool {
        mail::owner_of(public_id)
            .is_ok_and(|owner| self.inner.sync_slots.is_running(&owner.as_str().to_owned()))
    }

    /// How many Syncs of the person with public id `public_id` wait for their
    /// running background sync now (tests).
    #[doc(hidden)]
    pub fn joined_background_syncs(&self, public_id: &str) -> usize {
        mail::owner_of(public_id).map_or(0, |owner| {
            self.inner.sync_slots.joined(&owner.as_str().to_owned())
        })
    }

    /// How many Syncs the person with public id `public_id` pressed wait for
    /// their sync slot now (tests).
    #[doc(hidden)]
    pub fn waiting_syncs(&self, public_id: &str) -> usize {
        mail::owner_of(public_id).map_or(0, |owner| {
            self.inner
                .sync_slots
                .waiting_presses(&owner.as_str().to_owned())
        })
    }

    /// Users with a send request in progress.
    pub(crate) fn sending(&self) -> &Mutex<HashSet<i64>> {
        &self.inner.sending
    }

    /// Server-wide permits for send requests in progress.
    pub(crate) fn send_permits(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.inner.send_permits
    }

    /// Attachment downloads in progress, per user.
    pub(crate) fn downloading(&self) -> &Mutex<std::collections::HashMap<i64, usize>> {
        &self.inner.downloading
    }

    /// Picture lists being worked out, per user.
    pub(crate) fn listing_pictures(&self) -> &Mutex<std::collections::HashMap<i64, usize>> {
        &self.inner.listing_pictures
    }

    /// Server-wide permits for picture lists being worked out.
    pub(crate) fn picture_list_permits(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.inner.picture_list_permits
    }

    /// Mail searches in progress, per user.
    pub(crate) fn searching(&self) -> &Mutex<std::collections::HashMap<i64, usize>> {
        &self.inner.searching
    }

    /// Mail actions in progress, per user.
    pub(crate) fn acting(&self) -> &Mutex<std::collections::HashMap<i64, usize>> {
        &self.inner.acting
    }

    /// Server-wide permits for mail actions in progress.
    pub(crate) fn action_permits(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.inner.action_permits
    }

    /// Server-wide permits for attachment downloads in progress.
    pub(crate) fn download_permits(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.inner.download_permits
    }

    /// How many attachment downloads hold a server-wide slot now (they count
    /// until their connection has ended).
    pub fn downloads_running(&self) -> usize {
        self.inner
            .mail_options
            .download_concurrency
            .max(1)
            .saturating_sub(self.inner.download_permits.available_permits())
    }

    /// Server-wide permits for mail searches in progress.
    pub(crate) fn search_permits(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.inner.search_permits
    }

    /// How many mail searches hold a server-wide slot now (they count until
    /// their store work has ended, even when the request was dropped).
    pub fn searches_running(&self) -> usize {
        mail::SEARCHES_SERVER_WIDE.saturating_sub(self.inner.search_permits.available_permits())
    }

    /// Sent-copy outcomes by idempotency key.
    pub(crate) fn sent_copies(&self) -> &Mutex<api::send::SentCopyRegistry> {
        &self.inner.sent_copies
    }

    /// Mailbox Login "add the mailbox automatically" waiting for the second step.
    pub fn deferred_mailboxes(&self) -> &api::two_step::DeferredMailboxes {
        &self.inner.deferred_mailboxes
    }

    /// Passkey and security key challenges waiting for their answer.
    pub fn passkey_challenges(&self) -> &api::passkeys::Challenges {
        &self.inner.passkey_challenges
    }

    /// Starts the background housekeeping of the running server: every minute,
    /// drops the deferred mailboxes (and their passwords) whose pending sign-in
    /// expired or was deleted ([`api::two_step::sweep_deferred_mailboxes`]),
    /// deletes expired permissions to re-link single sign-on, deletes
    /// provisional people whose first sign-in is gone
    /// ([`store::delete_orphan_provisional_people`]) and desktop app link
    /// requests that expired more than a day ago
    /// ([`store::people::delete_expired_link_requests`]), ends Link To Me links
    /// whose administrator is blocked or no longer one and turns off their app
    /// passwords in Mailcow (`api::link_to_me::tidy`), and the list entries
    /// of tags removed more than 30 days ago
    /// ([`store::tags::delete_old_removed`], never mail): one
    /// [`Self::housekeeping_pass`] a minute. Call once, inside the Tokio runtime.
    pub fn spawn_housekeeping(&self) -> tokio::task::JoinHandle<()> {
        let state = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                state.housekeeping_pass().await;
            }
        })
    }

    /// One pass of the housekeeping (see [`Self::spawn_housekeeping`]). Each
    /// sweep runs in its own write transaction; a failed one is logged and the
    /// others still run.
    pub async fn housekeeping_pass(&self) {
        if let Err(err) = api::two_step::sweep_deferred_mailboxes(self).await {
            tracing::warn!(error = %err, "cannot sweep the mailboxes waiting for a second step");
        }
        let now = self.clock().now();
        if let Err(err) = self
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                store::delete_expired_relink_allowances(&tx, now)?;
                Ok(tx.commit()?)
            })
            .await
        {
            tracing::warn!(error = %err, "cannot sweep expired permissions to re-link");
        }
        if let Err(err) = self
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                store::delete_orphan_provisional_people(&tx, now)?;
                Ok(tx.commit()?)
            })
            .await
        {
            tracing::warn!(error = %err, "cannot sweep abandoned first sign-ins of added people");
        }
        if let Err(err) = self
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                store::people::delete_expired_link_requests(&tx, now)?;
                Ok(tx.commit()?)
            })
            .await
        {
            tracing::warn!(error = %err, "cannot sweep expired desktop app link requests");
        }
        if let Err(err) = api::link_to_me::tidy(self).await {
            tracing::warn!(error = %err, "cannot tidy up Link To Me links");
        }
        // Tags removed from a person's list more than 30 days ago: only the
        // list entry goes, never mail (the owner's decision).
        if let Err(err) = self
            .db()
            .call(move |c| {
                let tx = store::write_tx(c)?;
                store::tags::delete_old_removed(&tx, now, None)?;
                Ok(tx.commit()?)
            })
            .await
        {
            tracing::warn!(error = %err, "cannot sweep tags removed more than 30 days ago");
        }
    }

    /// Starts background mail sync ([`background`]) with `options`, inside the
    /// Tokio runtime. The caller keeps the handle and stops it
    /// ([`wemailit_core::background::BackgroundSync::stop`]) before the server
    /// ends, so no sync outlives the engine; dropping it aborts the syncs.
    ///
    /// # Errors
    ///
    /// When background sync already runs for this state (it can be started
    /// again once that one has stopped).
    pub fn start_background_sync(
        &self,
        options: &background::BackgroundOptions,
    ) -> anyhow::Result<wemailit_core::background::BackgroundSync<background::Key>> {
        let mut current = self
            .inner
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if current.as_ref().is_some_and(|r| !r.manual.is_closed()) {
            anyhow::bail!("background mail sync already runs");
        }
        let running = background::spawn(self, options);
        *current = Some(background::Running {
            manual: running.manual_syncs(),
            status: running.status(),
            interval: options.schedule.interval,
        });
        Ok(running)
    }

    /// Starts background mail sync every `minutes`
    /// (`WEMAILIT_BACKGROUND_SYNC_MINUTES`) with the engine's `limits`, as
    /// the server binary does: `0` starts nothing (`None`).
    ///
    /// # Errors
    ///
    /// As [`Self::start_background_sync`].
    pub fn start_configured_background_sync(
        &self,
        minutes: u32,
        limits: &wemailit_core::EngineLimits,
    ) -> anyhow::Result<Option<wemailit_core::background::BackgroundSync<background::Key>>> {
        background::BackgroundOptions::every_minutes(minutes, limits)
            .map(|o| self.start_background_sync(&o))
            .transpose()
    }

    /// Whether background mail sync runs for this state (tests).
    #[doc(hidden)]
    pub fn background_sync_running(&self) -> bool {
        self.inner
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|r| !r.manual.is_closed())
    }

    /// Rebuilds the mail engine's connect policy from the stored settings. Called
    /// after every change of the Mail Server or the sign-in settings. If the
    /// settings cannot be turned into a policy, the bare `server` policy (no
    /// allow-list) is used, so nothing extra is allowed by mistake.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub async fn refresh_mail_policy(&self) -> Result<()> {
        let built = self
            .db()
            .call(|c| Ok(mail::stored_connect_policy(c)))
            .await?;
        let policy = built.unwrap_or_else(|err| {
            tracing::error!(error = %err, "cannot build the mail connect policy; allowing no extra hosts");
            wemailit_core::ConnectPolicy::server()
        });
        self.engine()
            .set_policy(policy)
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// Single sign-on state.
    pub fn oidc(&self) -> &oidc::Oidc {
        &self.inner.oidc
    }

    /// Password hasher.
    pub fn hasher(&self) -> &Hasher {
        &self.inner.hasher
    }

    /// Throttle state.
    pub fn throttle(&self) -> &Throttle {
        &self.inner.throttle
    }

    /// The mail owners whose own mailbox link is being changed right now.
    pub(crate) fn linking_mailbox(&self) -> &Arc<Mutex<HashSet<String>>> {
        &self.inner.linking_mailbox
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

    /// Notes a request from `peer` that looks like it came through a reverse proxy
    /// not listed in `WEMAILIT_TRUSTED_PROXIES` (see [`net::looks_like_untrusted_proxy`])
    /// and logs a warning the first time.
    pub fn note_untrusted_proxy(&self, peer: IpAddr) {
        if !self.inner.untrusted_proxy_seen.swap(true, Ordering::SeqCst) {
            tracing::warn!(
                peer = %peer,
                "a request from {peer} carried X-Forwarded-For/Forwarded headers, but {peer} is not \
                 listed in WEMAILIT_TRUSTED_PROXIES. If a reverse proxy runs in front of WeMailIt, add \
                 its address: until then every client shares the proxy's sign-in limits, so one \
                 attacker can slow down or block sign-in for everyone. This warning is shown once."
            );
        }
    }

    /// Whether [`AppState::note_untrusted_proxy`] has been triggered.
    pub fn untrusted_proxy_seen(&self) -> bool {
        self.inner.untrusted_proxy_seen.load(Ordering::SeqCst)
    }

    /// Until when (Unix seconds) setup codes are not checked after a replacement.
    pub fn setup_code_paused_until(&self) -> i64 {
        self.inner.setup_code_paused_until.load(Ordering::SeqCst)
    }

    /// Pauses setup code checks until `until`.
    pub fn pause_setup_code(&self, until: i64) {
        self.inner
            .setup_code_paused_until
            .fetch_max(until, Ordering::SeqCst);
    }

    /// Claims a Detect Settings run for the setup session `session`: `None`
    /// while that session already has one running, or while
    /// [`MAX_SETUP_DETECTIONS`] run server-wide.
    pub fn claim_setup_detection(&self, session: [u8; 32]) -> Option<DetectionClaim> {
        let mut running = self
            .inner
            .setup_detections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if running.len() >= MAX_SETUP_DETECTIONS || !running.insert(session) {
            return None;
        }
        Some(DetectionClaim {
            running: self.inner.setup_detections.clone(),
            session,
        })
    }
}

/// Creates the data directory if it is missing: owner-only (`0700`) on Unix, with a
/// `.gitignore` that ignores everything in it, so a development data directory inside
/// a checkout (the default `data`) cannot be committed by accident. An existing
/// directory that others can read or enter is tightened to owner-only on Unix; if
/// that fails (for example, it belongs to another user), a warning is logged.
///
/// # Errors
///
/// Fails if the directory cannot be created or a new directory cannot be restricted.
pub fn create_data_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        tighten_existing_dir(dir);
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

#[cfg(unix)]
fn tighten_existing_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = match std::fs::metadata(dir) {
        Ok(m) => m.permissions().mode(),
        Err(err) => {
            tracing::warn!(dir = %dir.display(), %err, "cannot check the data directory's permissions");
            return;
        }
    };
    // Group and other permission bits; written as a mask because that is how modes are read.
    #[allow(clippy::verbose_bit_mask)]
    if mode & 0o077 == 0 {
        return;
    }
    match std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o700)) {
        Ok(()) => tracing::info!(
            dir = %dir.display(),
            "restricted the data directory to its owner (it was {:o})",
            mode & 0o777
        ),
        Err(err) => tracing::warn!(
            dir = %dir.display(),
            %err,
            "the data directory is readable by other users and could not be restricted; \
             run chmod 700 on it"
        ),
    }
}

#[cfg(not(unix))]
fn tighten_existing_dir(_dir: &Path) {}

/// The mail store's checks before anything else at start: its schema name
/// (never the server's own). They come before the `server.db` import or
/// anything else creates or migrates in the database, so a refusal leaves both
/// the database and the files as they were. Returns the mail store's
/// connection settings. The old `mail.db` is imported later, after the
/// server's own data is open ([`import::mail`]).
fn check_mail_store_before_start(options: &ServerOptions) -> Result<wemailit_sql::PgConfig> {
    if let Some(server_schema) = options.database.schema() {
        mail::check_mail_schema(&options.mail_schema, server_schema)?;
    }
    Ok(options.mail_database())
}

/// Re-seals authenticator secrets sealed with a previous key (inside the
/// caller's transaction). Fails on an unknown key id. Returns how many.
fn rotate_two_step_secrets(conn: &wemailit_sql::Conn, keys: &Keyring) -> Result<usize> {
    let rows = store::two_step_secret_key_ids(conn)?;
    if let Some((_, _, _, id)) = rows.iter().find(|(_, _, _, id)| !keys.knows(id)) {
        anyhow::bail!(
            "two-step verification secrets were encrypted with key id {id:?}, which is not \
             configured. Set WEMAILIT_SECRET_KEY to the key used before, or list it in \
             WEMAILIT_SECRET_KEY_PREVIOUS."
        );
    }
    let mut n = 0;
    for (user_id, public_id, kind, key_id) in rows {
        if key_id == keys.current_id() {
            continue;
        }
        if let Some(sealed) = store::two_step_sealed(conn, user_id, kind)? {
            let slot = two_step::slot_for(&public_id, kind);
            let plain = keys.open(&slot, &sealed)?;
            store::reseal_two_step(conn, user_id, kind, &keys.seal(&slot, &plain)?)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Refuses to start if a secret was sealed with an unknown key; re-seals secrets
/// sealed with a previous key under the current one.
fn rotate_secrets(conn: &wemailit_sql::Conn, keys: &Keyring, now: i64) -> Result<()> {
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
    let tx = store::write_tx(conn)?;
    for name in &stale {
        if let Some(sealed) = store::get_secret(&tx, name)? {
            let plain = keys.open(name, &sealed)?;
            store::put_secret(&tx, name, &keys.seal(name, &plain)?, now)?;
        }
    }
    // Mail account passwords (their own table), in the same transaction: either
    // everything is under the current key afterwards or nothing changed.
    let mail = mail::rotate_mail_secrets(&tx, keys, now)?;
    let two_step = rotate_two_step_secrets(&tx, keys)?;
    let count = stale.len() + mail + two_step;
    if count == 0 {
        return Ok(());
    }
    store::audit(
        &tx,
        &store::NewAudit {
            actor_user_id: None,
            actor: "system",
            action: "secrets.reencrypted",
            client_ip: None,
            details: serde_json::json!({
                "count": count,
                "mailPasswords": mail,
                "keyId": keys.current_id()
            }),
        },
        now,
    )?;
    tx.commit()?;
    tracing::info!(
        count,
        mail_passwords = mail,
        key_id = keys.current_id(),
        "re-encrypted stored secrets under the current key"
    );
    Ok(())
}

/// Whether a request is `POST /api/v1/mail/accounts/{id}/send` or `POST
/// /api/v1/mail/accounts/{id}/drafts` (the only routes with a longer time limit
/// and their own body limit: both carry a whole message).
pub(crate) fn is_send_request(method: &axum::http::Method, path: &str) -> bool {
    if method != axum::http::Method::POST {
        return false;
    }
    let Some(rest) = path.strip_prefix("/api/v1/mail/accounts/") else {
        return false;
    };
    match rest.split_once('/') {
        Some((id, "send" | "drafts")) => !id.is_empty(),
        _ => false,
    }
}

/// Answers `408` when a request takes longer than its time limit (see [`app`]).
async fn request_timeout(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let limit = if is_send_request(req.method(), req.uri().path()) {
        serve::SEND_REQUEST_TIMEOUT
    } else {
        serve::REQUEST_TIMEOUT
    };
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(res) => res,
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

/// Builds the application router.
///
/// - `/api/v1/...` is the JSON API (see [`api::ApiDoc`]).
/// - Everything else is served from `web_dir`; unknown paths fall back to
///   `index.html` so client-side routing works.
/// - Every response carries the security headers from [`headers`].
/// - Every request must be answered within [`serve::REQUEST_TIMEOUT`] (else `408`),
///   except `POST /api/v1/mail/accounts/{accountId}/send` and `.../drafts`, which
///   may carry a large body and wait for the mail server:
///   [`serve::SEND_REQUEST_TIMEOUT`].
/// - Responses under `/api/v1` that did not come from the classified route table are
///   replaced by a `500` ([`api::require_classified`]).
/// - `5xx` responses are logged at `ERROR`, except the expected `501 not available
///   yet`, which is logged at `DEBUG`.
/// - Request spans carry the method and path, never the query string.
pub fn app(state: &AppState, web_dir: &Path) -> Router {
    let spa = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    let secure = state.secure_cookies();

    // The request span names the path only: a query string can hold private text
    // (the words of a mail search) and must never reach the log.
    let trace = TraceLayer::new_for_http()
        .make_span_with(|req: &axum::extract::Request| {
            tracing::debug_span!(
                "request",
                method = %req.method(),
                path = %req.uri().path(),
            )
        })
        .on_failure(
            |class: ServerErrorsFailureClass,
             latency: std::time::Duration,
             _span: &tracing::Span| {
                let ms = latency.as_millis();
                match class {
                    ServerErrorsFailureClass::StatusCode(status) => {
                        tracing::error!(latency_ms = ms, %status, "response failed");
                    }
                    ServerErrorsFailureClass::Error(err) => {
                        tracing::error!(latency_ms = ms, error = %err, "response failed");
                    }
                }
            },
        );

    let api = api::router(state);
    let (sso, _) = api::sso_routes(state);
    Router::new()
        .nest(api::SSO_PREFIX, sso)
        // `nest` does not match the bare trailing slash; send it to the API's own
        // JSON 404 rather than the web client.
        .route_service("/api/v1/", api.clone().into_service())
        .nest("/api/v1", api)
        .fallback_service(spa)
        .layer(axum::middleware::from_fn(api::require_classified))
        .layer(axum::middleware::from_fn(request_timeout))
        .layer(axum::middleware::from_fn(move |req, next| {
            headers::security_headers(secure, req, next)
        }))
        .layer(trace)
}
