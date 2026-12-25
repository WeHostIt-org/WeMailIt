//! Server configuration, read from environment variables.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `WEMAILIT_BIND` | `127.0.0.1:8080` | Address and port to listen on |
//! | `WEMAILIT_WEB_DIR` | `web/dist` | Directory containing the built web client |
//! | `WEMAILIT_DATA_DIR` | `data` | Directory for the generated master key (both stores are in PostgreSQL) |
//! | `WEMAILIT_DATABASE_URL` | unset (required to serve) | PostgreSQL 18 database: `postgres://user@host:port/db` (`sslmode` `verify-full` by default; `disable` only on a private network, warned about otherwise) |
//! | `WEMAILIT_DATABASE_PASSWORD_FILE` | unset | File containing the database password (preferred over the next) |
//! | `WEMAILIT_DATABASE_PASSWORD` | unset | The database password itself |
//! | `WEMAILIT_DATABASE_SCHEMA` | `server` | Schema of the server's own data in that database (not `public`, `information_schema` or `pg_…`; owned by the database user) |
//! | `WEMAILIT_DATABASE_MAIL_SCHEMA` | `mail` | Schema of the mail engine's store in the same database (same rules; never the same as `WEMAILIT_DATABASE_SCHEMA`) |
//! | `WEMAILIT_SECRET_KEY` | unset | Master key, base64 of 32 bytes (see [`crate::crypto`]) |
//! | `WEMAILIT_SECRET_KEY_FILE` | unset | File containing the master key |
//! | `WEMAILIT_SECRET_KEY_PREVIOUS` | unset | Older keys, decrypt only (rotation) |
//! | `WEMAILIT_SECRET_KEY_PREVIOUS_FILE` | unset | File with older keys, one per line |
//! | `WEMAILIT_PUBLIC_URL` | unset | Public origin, e.g. `https://webmail.example.com` |
//! | `WEMAILIT_TRUSTED_PROXIES` | unset | Reverse proxy IPs/CIDRs whose `X-Forwarded-For` is believed |
//! | `WEMAILIT_INSECURE_DEV_COOKIES` | `false` | Local development over plain HTTP only: drop `Secure` and HSTS |
//! | `WEMAILIT_LOG` | `info` | Log filter (`tracing` `EnvFilter` syntax) |
//! | `WEMAILIT_LOG_FORMAT` | `text` | `text` or `json` |
//! | `WEMAILIT_AUDIT_MAX_ROWS` | `100000` | Audit log entries kept (at least 1000) |
//! | `WEMAILIT_AUDIT_RETENTION_DAYS` | `365` | Audit log entries older than this are deleted; `0` keeps them until the row limit |
//! | `WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER` | `20` | Mail accounts one person may have (shared mailboxes an administrator gives them are not limited) |
//! | `WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT` | `250000` | Messages stored per mail account |
//! | `WEMAILIT_MAIL_MAX_CONNECTIONS` | `64` | Mail server connections open at once (server-wide) |
//! | `WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER` | `4` | Mail server connections open at once per person |
//! | `WEMAILIT_MAIL_MAX_MESSAGE_MB` | `64` | Largest message downloaded, in MiB (1–256) |
//! | `WEMAILIT_MAIL_MAX_ATTACHMENT_MB` | `40` | Largest attachment downloaded (decoded), in MiB (1–256) |
//! | `WEMAILIT_MAILBOX_LOGIN_CONCURRENCY` | `4` | Mailbox Login password checks running at once (server-wide) |
//! | `WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE` | `1000` | Most people Mailbox Login creates (1–1000000) |
//! | `WEMAILIT_SSO_MAX_PEOPLE` | `1000` | Most people single sign-on creates (1–1000000) |
//! | `WEMAILIT_HTML_WORKER` | `process` | `process`: HTML mail is sanitised in a helper process with a memory limit and a kill; `in-process`: inside the server (development only; refused by a release build unless `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS` is `1`) |
//! | `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS` | `false` | Lets a release build start with `WEMAILIT_HTML_WORKER=in-process` |
//! | `WEMAILIT_HTML_WORKER_MEMORY_MB` | `256` | Memory limit of one HTML mail helper process, in MiB (250–65536) |
//! | `WEMAILIT_BACKGROUND_SYNC_MINUTES` | `5` | How often the mail accounts of people who used WeMailIt in the last 30 minutes sync by themselves, in minutes (1–1440); `0` turns background sync off |
//! | `WEMAILIT_IMAGES_DENY` | unset | Comma-separated IPs/CIDRs (IPv4 and IPv6) Load Images never fetches pictures from, on top of the built-in refusals; list the server's own public addresses |
//! | `WEMAILIT_IMPORT_WITHOUT` | unset | `mail.db` or `server.db`: states that this old file really does not exist, so the other is imported alone at the first start against PostgreSQL (without it, only one of the two refuses to start) |
//! | `WEMAILIT_IMPORT_SQLITE_MINUTES` | unset | Base of SQLite's time budget for opening and checking an old `server.db` or `mail.db`, in minutes (1–1440); unset: 2 for `server.db`, 10 plus 1 per GiB (at most 6 hours) for `mail.db` |
//!
//! The key variables are read by [`crate::crypto::Keyring::load`], not here, so the
//! key never sits in [`Config`]. Likewise the database password: [`Config`] keeps
//! the URL (its `Debug` hides any password in it) and the password file's path;
//! [`Config::database`] reads the password when it builds the connection settings.
//!
//! # `WEMAILIT_PUBLIC_URL` without `WEMAILIT_TRUSTED_PROXIES`
//!
//! An `https://` public URL means TLS ends in front of WeMailIt, so a reverse proxy
//! (or TLS terminator) connects to it. Without `WEMAILIT_TRUSTED_PROXIES`, every
//! request then appears to come from that proxy and all clients share one set of
//! per-address sign-in limits: a single attacker can slow down or block sign-in for
//! everyone. This combination is therefore refused at start with an explanation.
//! It never affects the local quick start (no public URL), an `http://` public URL
//! (local development) only gets a warning, and the fix is always available: list
//! the address the proxy connects from (harmless even if the proxy sends no
//! `X-Forwarded-For`).

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{bail, Context, Result};

use crate::net::TrustedProxies;
use crate::store::AuditLimits;

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable lines.
    Text,
    /// One JSON object per line.
    Json,
}

/// Runtime configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Socket address to bind.
    pub bind: SocketAddr,
    /// Directory with the built web client (`index.html` and assets).
    pub web_dir: PathBuf,
    /// Directory for persistent server data.
    pub data_dir: PathBuf,
    /// `WEMAILIT_DATABASE_URL`, checked.
    pub database_url: Option<DatabaseUrl>,
    /// `WEMAILIT_DATABASE_PASSWORD_FILE`.
    pub database_password_file: Option<PathBuf>,
    /// `WEMAILIT_DATABASE_SCHEMA`, checked.
    pub database_schema: String,
    /// `WEMAILIT_DATABASE_MAIL_SCHEMA`, checked (never the same as
    /// `database_schema`).
    pub database_mail_schema: String,
    /// Public origin (`scheme://host[:port]`), if configured.
    pub public_origin: Option<String>,
    /// Trusted reverse proxies.
    pub trusted_proxies: TrustedProxies,
    /// `false` only when `WEMAILIT_INSECURE_DEV_COOKIES` is on.
    pub secure_cookies: bool,
    /// Log filter directive.
    pub log_filter: String,
    /// Log output format.
    pub log_format: LogFormat,
    /// Audit log limits.
    pub audit_limits: AuditLimits,
    /// Mail engine limits.
    pub mail: MailLimits,
    /// Most people single sign-on creates.
    pub sso_max_people: u32,
    /// `true` only when `WEMAILIT_HTML_WORKER` is `in-process` (development):
    /// HTML mail is then sanitised inside the server process.
    pub html_in_process: bool,
    /// `WEMAILIT_BACKGROUND_SYNC_MINUTES`: minutes between background syncs of
    /// an account (0: off). See [`crate::background`].
    pub background_sync_minutes: u32,
    /// `WEMAILIT_IMAGES_DENY`: addresses Load Images never fetches pictures
    /// from, on top of the built-in refusals (it can only refuse more).
    pub images_deny: wemailit_core::PictureDenyList,
    /// `WEMAILIT_IMPORT_WITHOUT` and `WEMAILIT_IMPORT_SQLITE_MINUTES`: the
    /// settings for importing the old `server.db` and `mail.db` at start.
    pub import: crate::import::StartOptions,
}

/// `WEMAILIT_DATABASE_URL` as given (checked when read). Its `Debug` shows it with
/// any password replaced, and the text is wiped from memory when dropped (it may
/// carry a password).
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseUrl(zeroize::Zeroizing<String>);

impl std::fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match wemailit_sql::PgConfig::from_url(&self.0) {
            Ok(c) => write!(f, "DatabaseUrl({})", c.redacted()),
            Err(_) => f.write_str("DatabaseUrl(<invalid>)"),
        }
    }
}

/// The variable with the database password (the file variable is preferred).
pub const DATABASE_PASSWORD: &str = "WEMAILIT_DATABASE_PASSWORD";

impl Config {
    /// The PostgreSQL settings of the server's own data: the URL, the password
    /// (from `WEMAILIT_DATABASE_PASSWORD_FILE`, else `WEMAILIT_DATABASE_PASSWORD`
    /// through `lookup`) and the schema.
    ///
    /// # Errors
    ///
    /// No `WEMAILIT_DATABASE_URL`, or an unreadable password file.
    pub fn database(
        &self,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<wemailit_sql::PgConfig> {
        let Some(url) = &self.database_url else {
            bail!(
                "WEMAILIT_DATABASE_URL is not set: the server keeps its data in PostgreSQL 18, \
                 for example postgres://wemailit@db.example.com:5432/wemailit (TLS with the \
                 certificate checked is the default), with the password in \
                 WEMAILIT_DATABASE_PASSWORD_FILE (see docs/install.md, \"Database\")"
            );
        };
        let mut config = wemailit_sql::PgConfig::from_url(&url.0)
            .context("WEMAILIT_DATABASE_URL is not a valid postgres:// URL")?
            .with_application_name("wemailit-server")
            .with_schema(&self.database_schema);
        if let Some(file) = &self.database_password_file {
            config = config
                .with_password_file(file)
                .context("cannot read WEMAILIT_DATABASE_PASSWORD_FILE")?;
        } else if let Some(password) = lookup(DATABASE_PASSWORD).filter(|p| !p.is_empty()) {
            config = config.with_password(zeroize::Zeroizing::new(password));
        }
        Ok(config)
    }
}

/// What the start-up log should warn about in the database settings: a password
/// inside `WEMAILIT_DATABASE_URL` (URLs end up in process listings, shell
/// histories and support pastes), and `sslmode=disable` towards a host that is
/// neither loopback nor a single-label name (a Compose service such as `db` on
/// the private container network is the one place plain text is expected;
/// anywhere else the password and all data cross the network readable, and the
/// database may ask for the password in the clear). Warned, not refused: the
/// operator may know the network is private.
pub fn database_warnings(config: &wemailit_sql::PgConfig) -> Vec<&'static str> {
    let mut warnings = Vec::new();
    if config.password_came_from_url() {
        warnings.push(
            "the database password is inside WEMAILIT_DATABASE_URL; put it in the file \
             named by WEMAILIT_DATABASE_PASSWORD_FILE instead and remove it from the URL",
        );
    }
    if config.sslmode() == wemailit_sql::SslMode::Disable && !private_host(config.host()) {
        warnings.push(
            "WEMAILIT_DATABASE_URL has sslmode=disable for a host that is not on this \
             machine: the database password and every stored value cross the network \
             unencrypted, and anyone on the path can read or change them. Use \
             sslmode=verify-full (the default), or disable TLS only on a private network",
        );
    }
    warnings
}

/// Loopback, or a single-label name (a container service on a private network).
fn private_host(host: &str) -> bool {
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost") || !host.contains('.'),
    }
}

/// The mail engine limits an operator can change (`WEMAILIT_MAIL_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailLimits {
    /// Mail accounts per person.
    pub max_accounts_per_user: u32,
    /// Messages stored per account.
    pub max_messages_per_account: u64,
    /// Mail server connections at once, server-wide.
    pub max_connections: usize,
    /// Mail server connections at once per person.
    pub max_connections_per_user: usize,
    /// Largest downloaded message, in MiB.
    pub max_message_mb: usize,
    /// Largest downloaded attachment (decoded), in MiB.
    pub max_attachment_mb: usize,
    /// Mailbox Login checks at once, server-wide.
    pub mailbox_login_concurrency: usize,
    /// Most people Mailbox Login creates.
    pub mailbox_login_max_people: u32,
    /// Memory limit of one HTML mail helper process, in MiB.
    pub html_worker_memory_mb: u64,
}

impl Default for MailLimits {
    fn default() -> Self {
        let engine = wemailit_core::EngineLimits::default();
        Self {
            max_accounts_per_user: engine.max_accounts_per_owner,
            max_messages_per_account: engine.max_messages_per_account,
            max_connections: engine.max_connections,
            max_connections_per_user: engine.max_connections_per_owner,
            max_message_mb: engine.max_body_size / (1024 * 1024),
            max_attachment_mb: engine.max_attachment_download_size / (1024 * 1024),
            mailbox_login_concurrency: crate::mail::MailOptions::default().verify_concurrency,
            mailbox_login_max_people: crate::mail::MailOptions::default().max_mailbox_people,
            html_worker_memory_mb: engine.html_worker_memory / (1024 * 1024),
        }
    }
}

impl MailLimits {
    /// The engine and Mailbox Login options with these limits.
    pub fn options(&self) -> crate::mail::MailOptions {
        let mut options = crate::mail::MailOptions::default();
        options.limits.max_accounts_per_owner = self.max_accounts_per_user;
        options.limits.max_messages_per_account = self.max_messages_per_account;
        options.limits.max_connections = self.max_connections;
        options.limits.max_connections_per_owner = self.max_connections_per_user;
        options.limits.max_body_size = self.max_message_mb * 1024 * 1024;
        options.limits.max_attachment_download_size = self.max_attachment_mb * 1024 * 1024;
        options.verify_concurrency = self.mailbox_login_concurrency;
        options.max_mailbox_people = self.mailbox_login_max_people;
        options.limits.html_worker_memory = self.html_worker_memory_mb * 1024 * 1024;
        options
    }

    fn from_lookup(lookup: &impl Fn(&str) -> Option<String>) -> Result<Self> {
        let d = Self::default();
        let get = |name: &str| lookup(name);
        let limits = Self {
            max_accounts_per_user: parse_number(
                "WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER",
                get("WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER").as_deref(),
                d.max_accounts_per_user,
            )?,
            max_messages_per_account: parse_number(
                "WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT",
                get("WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT").as_deref(),
                d.max_messages_per_account,
            )?,
            max_connections: parse_number(
                "WEMAILIT_MAIL_MAX_CONNECTIONS",
                get("WEMAILIT_MAIL_MAX_CONNECTIONS").as_deref(),
                d.max_connections,
            )?,
            max_connections_per_user: parse_number(
                "WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER",
                get("WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER").as_deref(),
                d.max_connections_per_user,
            )?,
            max_message_mb: parse_number(
                "WEMAILIT_MAIL_MAX_MESSAGE_MB",
                get("WEMAILIT_MAIL_MAX_MESSAGE_MB").as_deref(),
                d.max_message_mb,
            )?,
            max_attachment_mb: parse_number(
                "WEMAILIT_MAIL_MAX_ATTACHMENT_MB",
                get("WEMAILIT_MAIL_MAX_ATTACHMENT_MB").as_deref(),
                d.max_attachment_mb,
            )?,
            mailbox_login_concurrency: parse_number(
                "WEMAILIT_MAILBOX_LOGIN_CONCURRENCY",
                get("WEMAILIT_MAILBOX_LOGIN_CONCURRENCY").as_deref(),
                d.mailbox_login_concurrency,
            )?,
            mailbox_login_max_people: parse_number(
                "WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE",
                get("WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE").as_deref(),
                d.mailbox_login_max_people,
            )?,
            html_worker_memory_mb: parse_number(
                "WEMAILIT_HTML_WORKER_MEMORY_MB",
                get("WEMAILIT_HTML_WORKER_MEMORY_MB").as_deref(),
                d.html_worker_memory_mb,
            )?,
        };
        if !(1..=1_000_000).contains(&limits.mailbox_login_max_people) {
            bail!("WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE must be 1 to 1000000");
        }
        if limits.max_accounts_per_user == 0 || limits.max_messages_per_account == 0 {
            bail!("WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER and WEMAILIT_MAIL_MAX_MESSAGES_PER_ACCOUNT must be at least 1");
        }
        if !(1..=10_000).contains(&limits.max_connections)
            || !(1..=limits.max_connections).contains(&limits.max_connections_per_user)
        {
            bail!(
                "WEMAILIT_MAIL_MAX_CONNECTIONS must be 1 to 10000, and \
                 WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER 1 to WEMAILIT_MAIL_MAX_CONNECTIONS"
            );
        }
        if !(1..=256).contains(&limits.max_message_mb) {
            bail!("WEMAILIT_MAIL_MAX_MESSAGE_MB must be 1 to 256");
        }
        if !(1..=256).contains(&limits.max_attachment_mb) {
            bail!("WEMAILIT_MAIL_MAX_ATTACHMENT_MB must be 1 to 256");
        }
        if !(1..=64).contains(&limits.mailbox_login_concurrency) {
            bail!("WEMAILIT_MAILBOX_LOGIN_CONCURRENCY must be 1 to 64");
        }
        let least = html_worker_memory_min_mb();
        if !(least..=65_536).contains(&limits.html_worker_memory_mb) {
            bail!(
                "WEMAILIT_HTML_WORKER_MEMORY_MB must be {least} to 65536, got {}: below {least} \
                 MiB the largest messages the HTML mail limits let through (2 MiB of HTML \
                 with 5 MiB of inline images) could be shown as text for lack of memory",
                limits.html_worker_memory_mb
            );
        }
        Ok(limits)
    }
}

/// The smallest `WEMAILIT_HTML_WORKER_MEMORY_MB`: the engine's minimum for its
/// default HTML limits (which the server does not change), in whole MiB.
pub fn html_worker_memory_min_mb() -> u64 {
    wemailit_core::EngineLimits::default()
        .min_html_worker_memory()
        .div_ceil(1024 * 1024)
}

/// The variable that, in a release build, allows `WEMAILIT_HTML_WORKER=in-process`.
pub const ALLOW_IN_PROCESS: &str = "WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS";

/// `WEMAILIT_HTML_WORKER` (`value`) with `WEMAILIT_HTML_WORKER_ALLOW_IN_PROCESS`
/// (`allow`): whether HTML mail is sanitised inside the server. In a release
/// build (`release`) `in-process` is refused unless `allow` is `1`/`true`; a
/// debug build only warns at start.
fn parse_html_worker(value: Option<&str>, allow: Option<&str>, release: bool) -> Result<bool> {
    let in_process = match value.map(str::trim) {
        None | Some("" | "process") => false,
        Some("in-process") => true,
        Some(other) => bail!(
            "WEMAILIT_HTML_WORKER must be process or in-process (development only), got {other:?}"
        ),
    };
    let allowed = parse_bool(ALLOW_IN_PROCESS, allow)?;
    if in_process && release && !allowed {
        bail!(
            "WEMAILIT_HTML_WORKER=in-process is refused in a release build: HTML mail would \
             then be cleaned inside the server process, without the helper process's memory \
             limit and kill, so one hostile message could take the whole server down. Remove \
             WEMAILIT_HTML_WORKER (the default, process, is what production needs). If you \
             really want it, for example to diagnose a host where the helper process cannot \
             start, also set {ALLOW_IN_PROCESS}=1."
        );
    }
    Ok(in_process)
}

impl Config {
    /// Whether the configuration suggests clients may reach the server through a
    /// proxy that is not trusted: no trusted proxies and a non-loopback bind address.
    pub fn proxy_setup_unclear(&self) -> bool {
        self.trusted_proxies.is_empty() && !self.bind.ip().is_loopback()
    }
}

fn parse_number<T: std::str::FromStr>(name: &str, value: Option<&str>, default: T) -> Result<T> {
    match value.map(str::trim) {
        None | Some("") => Ok(default),
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("{name} must be a whole number, got {v:?}")),
    }
}

fn parse_bool(name: &str, value: Option<&str>) -> Result<bool> {
    match value.map(str::trim) {
        None | Some("" | "0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(other) => bail!("{name} must be true or false, got {other:?}"),
    }
}

/// `WEMAILIT_IMAGES_DENY`: the addresses Load Images never fetches from, on top
/// of the built-in refusals.
fn parse_images_deny(value: Option<&str>) -> Result<wemailit_core::PictureDenyList> {
    wemailit_core::PictureDenyList::parse(value.unwrap_or_default()).map_err(|e| {
        anyhow::anyhow!(
            "WEMAILIT_IMAGES_DENY must be a comma-separated list of IP addresses or CIDR ranges \
             (IPv4 or IPv6), at most {}: {e}",
            wemailit_core::PictureDenyList::MAX_ENTRIES
        )
    })
}

fn parse_origin(value: &str) -> Result<String> {
    let url = url::Url::parse(value.trim())
        .context("WEMAILIT_PUBLIC_URL must be a URL like https://webmail.example.com")?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        bail!("WEMAILIT_PUBLIC_URL must start with https:// (or http:// for local development)");
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        bail!("WEMAILIT_PUBLIC_URL must not have a path; WeMailIt must be served at the root");
    }
    Ok(url.origin().ascii_serialization())
}

impl Config {
    /// Reads the configuration from the process environment.
    ///
    /// # Errors
    ///
    /// Fails if a variable is set to an invalid value.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Reads the configuration through `lookup`, which maps a variable name to its
    /// value. Separated from [`Config::from_env`] so it can be tested without
    /// touching the process environment.
    ///
    /// # Errors
    ///
    /// Fails if a variable is set to an invalid value.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let bind = lookup("WEMAILIT_BIND")
            .unwrap_or_else(|| "127.0.0.1:8080".to_owned())
            .parse()
            .context("WEMAILIT_BIND must be an address like 0.0.0.0:8080")?;
        let web_dir =
            lookup("WEMAILIT_WEB_DIR").map_or_else(|| PathBuf::from("web/dist"), PathBuf::from);
        let data_dir = lookup("WEMAILIT_DATA_DIR")
            .filter(|v| !v.trim().is_empty())
            .map_or_else(|| PathBuf::from("data"), PathBuf::from);
        let (database_url, database_password_file, database_schema, database_mail_schema) =
            parse_database(&lookup)?;
        let public_origin = lookup("WEMAILIT_PUBLIC_URL")
            .filter(|v| !v.trim().is_empty())
            .map(|v| parse_origin(&v))
            .transpose()?;
        let trusted_proxies = TrustedProxies::parse(&lookup("WEMAILIT_TRUSTED_PROXIES").unwrap_or_default())
            .context("WEMAILIT_TRUSTED_PROXIES must be a comma-separated list of IP addresses or CIDR ranges")?;
        let secure_cookies = !parse_bool(
            "WEMAILIT_INSECURE_DEV_COOKIES",
            lookup("WEMAILIT_INSECURE_DEV_COOKIES").as_deref(),
        )?;
        let log_filter = lookup("WEMAILIT_LOG").unwrap_or_else(|| "info".to_owned());
        let log_format = match lookup("WEMAILIT_LOG_FORMAT").as_deref() {
            None | Some("text") => LogFormat::Text,
            Some("json") => LogFormat::Json,
            Some(other) => bail!("WEMAILIT_LOG_FORMAT must be 'text' or 'json', got {other:?}"),
        };
        if public_origin
            .as_deref()
            .is_some_and(|o| o.starts_with("https://"))
            && trusted_proxies.is_empty()
        {
            bail!(
                "WEMAILIT_PUBLIC_URL is an https:// address, so a reverse proxy runs in front of \
                 WeMailIt, but WEMAILIT_TRUSTED_PROXIES is not set. Without it every client shares \
                 the proxy's sign-in limits and one attacker can block sign-in for everyone. Set \
                 WEMAILIT_TRUSTED_PROXIES to the address the proxy connects from, e.g. \
                 127.0.0.1 for a proxy on the same host, or the gateway of WeMailIt's Docker \
                 network (10.252.57.1 with the shipped compose.yaml)."
            );
        }
        let audit_limits = parse_audit_limits(&lookup)?;
        let mail = MailLimits::from_lookup(&lookup)?;
        let sso_max_people = parse_number(
            "WEMAILIT_SSO_MAX_PEOPLE",
            lookup("WEMAILIT_SSO_MAX_PEOPLE").as_deref(),
            crate::oidc::OidcOptions::default().max_people,
        )?;
        if !(1..=1_000_000).contains(&sso_max_people) {
            bail!("WEMAILIT_SSO_MAX_PEOPLE must be 1 to 1000000");
        }
        let html_in_process = parse_html_worker(
            lookup("WEMAILIT_HTML_WORKER").as_deref(),
            lookup(ALLOW_IN_PROCESS).as_deref(),
            !cfg!(debug_assertions),
        )?;
        let background_sync_minutes = parse_number(
            "WEMAILIT_BACKGROUND_SYNC_MINUTES",
            lookup("WEMAILIT_BACKGROUND_SYNC_MINUTES").as_deref(),
            crate::background::DEFAULT_MINUTES,
        )?;
        if background_sync_minutes > crate::background::MAX_MINUTES {
            bail!(
                "WEMAILIT_BACKGROUND_SYNC_MINUTES must be 0 (off) to {}",
                crate::background::MAX_MINUTES
            );
        }
        let images_deny = parse_images_deny(lookup("WEMAILIT_IMAGES_DENY").as_deref())?;
        let import = parse_import(&lookup)?;
        Ok(Self {
            bind,
            web_dir,
            data_dir,
            database_url,
            database_password_file,
            database_schema,
            database_mail_schema,
            public_origin,
            trusted_proxies,
            secure_cookies,
            log_filter,
            log_format,
            audit_limits,
            mail,
            sso_max_people,
            html_in_process,
            background_sync_minutes,
            images_deny,
            import,
        })
    }
}

/// `WEMAILIT_IMPORT_WITHOUT` (`mail.db` or `server.db`) and
/// `WEMAILIT_IMPORT_SQLITE_MINUTES` (1 to 1440).
fn parse_import(lookup: &impl Fn(&str) -> Option<String>) -> Result<crate::import::StartOptions> {
    use crate::import::start::{IMPORT_SQLITE_MINUTES_VAR, IMPORT_WITHOUT_VAR, MAX_SQLITE_MINUTES};
    let without = crate::import::OldFile::parse_without(lookup(IMPORT_WITHOUT_VAR).as_deref())?;
    let sqlite_minutes = match lookup(IMPORT_SQLITE_MINUTES_VAR).as_deref().map(str::trim) {
        None | Some("") => None,
        Some(v) => {
            let minutes: u32 = parse_number(IMPORT_SQLITE_MINUTES_VAR, Some(v), 0)?;
            if !(1..=MAX_SQLITE_MINUTES).contains(&minutes) {
                bail!("{IMPORT_SQLITE_MINUTES_VAR} must be 1 to {MAX_SQLITE_MINUTES}");
            }
            Some(minutes)
        }
    };
    Ok(crate::import::StartOptions {
        without,
        sqlite_minutes,
    })
}

/// `WEMAILIT_AUDIT_MAX_ROWS` (at least 1000) and `WEMAILIT_AUDIT_RETENTION_DAYS`.
fn parse_audit_limits(lookup: &impl Fn(&str) -> Option<String>) -> Result<AuditLimits> {
    let defaults = AuditLimits::default();
    let audit_limits = AuditLimits {
        max_rows: parse_number(
            "WEMAILIT_AUDIT_MAX_ROWS",
            lookup("WEMAILIT_AUDIT_MAX_ROWS").as_deref(),
            defaults.max_rows,
        )?,
        retention_days: parse_number(
            "WEMAILIT_AUDIT_RETENTION_DAYS",
            lookup("WEMAILIT_AUDIT_RETENTION_DAYS").as_deref(),
            defaults.retention_days,
        )?,
    };
    if audit_limits.max_rows < 1000 {
        bail!("WEMAILIT_AUDIT_MAX_ROWS must be at least 1000");
    }
    Ok(audit_limits)
}

/// `WEMAILIT_DATABASE_URL` (checked, kept as text), `_PASSWORD_FILE`, `_SCHEMA`
/// (validated; default [`crate::store::DEFAULT_SCHEMA`]) and `_MAIL_SCHEMA`
/// (validated, never the same as `_SCHEMA`; default
/// [`wemailit_core::DEFAULT_MAIL_SCHEMA`]).
fn parse_database(
    lookup: &impl Fn(&str) -> Option<String>,
) -> Result<(Option<DatabaseUrl>, Option<PathBuf>, String, String)> {
    let url = lookup("WEMAILIT_DATABASE_URL")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(|v| {
            let v = zeroize::Zeroizing::new(v);
            wemailit_sql::PgConfig::from_url(&v)
                .map(|_| DatabaseUrl(v))
                .context(
                    "WEMAILIT_DATABASE_URL must be a URL like postgres://user@host:5432/db (see \
                     docs/install.md, \"Database\")",
                )
        })
        .transpose()?;
    let password_file = lookup("WEMAILIT_DATABASE_PASSWORD_FILE")
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from);
    let schema = lookup("WEMAILIT_DATABASE_SCHEMA")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| crate::store::DEFAULT_SCHEMA.to_owned());
    crate::store::check_schema_name(&schema).context(
        "WEMAILIT_DATABASE_SCHEMA must be a plain lower-case name such as server, \
         not public, information_schema or pg_...",
    )?;
    let mail_schema = lookup(MAIL_SCHEMA_VAR)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| wemailit_core::DEFAULT_MAIL_SCHEMA.to_owned());
    crate::mail::check_mail_schema(&mail_schema, &schema)?;
    Ok((url, password_file, schema, mail_schema))
}

/// The variable naming the mail store's schema.
pub const MAIL_SCHEMA_VAR: &str = "WEMAILIT_DATABASE_MAIL_SCHEMA";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let cfg = Config::from_lookup(|_| None).unwrap();
        assert_eq!(cfg.bind, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(cfg.web_dir, PathBuf::from("web/dist"));
        assert_eq!(cfg.data_dir, PathBuf::from("data"));
        assert_eq!(cfg.log_format, LogFormat::Text);
        assert!(cfg.secure_cookies);
        assert!(cfg.trusted_proxies.is_empty());
        assert_eq!(cfg.public_origin, None);
        assert!(!cfg.html_in_process, "the helper process by default");
        assert_eq!(
            cfg.mail.options().limits.html_worker_memory,
            256 * 1024 * 1024
        );
    }

    /// Finding 7: the memory minimum follows what the default HTML limits
    /// need, with a message that says why.
    #[test]
    fn the_worker_memory_minimum_is_what_the_html_limits_need() {
        assert_eq!(html_worker_memory_min_mb(), 250);
        let with = |v: &'static str| {
            Config::from_lookup(move |k| (k == "WEMAILIT_HTML_WORKER_MEMORY_MB").then(|| v.into()))
        };
        let err = with("64").unwrap_err().to_string();
        assert!(err.contains("250 to 65536"), "{err}");
        assert!(err.contains("inline images"), "{err}");
        assert!(with("249").is_err());
        assert_eq!(
            with("250")
                .unwrap()
                .mail
                .options()
                .limits
                .html_worker_memory,
            250 * 1024 * 1024
        );
        // What the server accepts, the engine accepts.
        let mut limits = wemailit_core::EngineLimits::default();
        limits.html_worker_memory = 250 * 1024 * 1024;
        assert!(limits.html_worker_memory >= limits.min_html_worker_memory());
    }

    /// Finding 13: a release build refuses `in-process` unless it is
    /// explicitly allowed; a debug build accepts it (and warns at start).
    #[test]
    fn in_process_html_cleaning_needs_a_second_variable_in_release_builds() {
        // Release.
        let err = parse_html_worker(Some("in-process"), None, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains(ALLOW_IN_PROCESS), "{err}");
        assert!(err.contains("release build"), "{err}");
        assert!(parse_html_worker(Some("in-process"), Some("0"), true).is_err());
        assert!(parse_html_worker(Some("in-process"), Some("false"), true).is_err());
        assert!(parse_html_worker(Some("in-process"), Some("yes"), true).is_err());
        assert!(parse_html_worker(Some("in-process"), Some("1"), true).unwrap());
        assert!(parse_html_worker(Some("in-process"), Some("true"), true).unwrap());
        assert!(!parse_html_worker(Some("process"), None, true).unwrap());
        assert!(!parse_html_worker(None, None, true).unwrap());
        // Allowing it does not turn it on.
        assert!(!parse_html_worker(None, Some("1"), true).unwrap());
        // Debug.
        assert!(parse_html_worker(Some("in-process"), None, false).unwrap());
        assert!(!parse_html_worker(Some(""), None, false).unwrap());
        assert!(parse_html_worker(Some("thread"), Some("1"), false).is_err());
        // Through the configuration, in this (test, debug) build.
        if cfg!(debug_assertions) {
            assert!(
                Config::from_lookup(|k| (k == "WEMAILIT_HTML_WORKER").then(|| "in-process".into()))
                    .unwrap()
                    .html_in_process
            );
        }
    }

    #[test]
    fn overrides_and_errors() {
        let cfg = Config::from_lookup(|k| match k {
            "WEMAILIT_BIND" => Some("0.0.0.0:9000".into()),
            "WEMAILIT_LOG_FORMAT" => Some("json".into()),
            "WEMAILIT_DATA_DIR" => Some("/var/lib/wemailit".into()),
            "WEMAILIT_PUBLIC_URL" => Some("https://Webmail.Example.com/".into()),
            "WEMAILIT_TRUSTED_PROXIES" => Some("172.16.0.0/12".into()),
            "WEMAILIT_INSECURE_DEV_COOKIES" => Some("true".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(cfg.bind.port(), 9000);
        assert_eq!(cfg.log_format, LogFormat::Json);
        assert_eq!(cfg.data_dir, PathBuf::from("/var/lib/wemailit"));
        assert_eq!(
            cfg.public_origin.as_deref(),
            Some("https://webmail.example.com")
        );
        assert!(!cfg.trusted_proxies.is_empty());
        assert!(!cfg.secure_cookies);

        let bad = |k: &'static str, v: &'static str| {
            Config::from_lookup(move |key| (key == k).then(|| v.into())).is_err()
        };
        assert!(bad("WEMAILIT_BIND", "nope"));
        assert!(bad("WEMAILIT_LOG_FORMAT", "xml"));
        assert!(bad("WEMAILIT_INSECURE_DEV_COOKIES", "yes please"));
        assert!(bad("WEMAILIT_TRUSTED_PROXIES", "everyone"));
        assert!(bad("WEMAILIT_PUBLIC_URL", "https://example.com/webmail"));
        assert!(bad("WEMAILIT_PUBLIC_URL", "ftp://example.com"));
        assert!(bad("WEMAILIT_AUDIT_MAX_ROWS", "999"));
        assert!(bad("WEMAILIT_AUDIT_RETENTION_DAYS", "forever"));
        assert!(bad("WEMAILIT_MAIL_MAX_CONNECTIONS", "0"));
        assert!(bad("WEMAILIT_MAIL_MAX_CONNECTIONS_PER_USER", "100"));
        assert!(bad("WEMAILIT_MAIL_MAX_MESSAGE_MB", "1000"));
        assert!(bad("WEMAILIT_MAIL_MAX_ATTACHMENT_MB", "0"));
        assert!(bad("WEMAILIT_MAIL_MAX_ATTACHMENT_MB", "257"));
        assert!(bad("WEMAILIT_MAILBOX_LOGIN_CONCURRENCY", "0"));
        assert!(bad("WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE", "0"));
        assert!(bad("WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER", "lots"));
        assert!(bad("WEMAILIT_HTML_WORKER", "thread"));
        assert!(bad("WEMAILIT_HTML_WORKER_MEMORY_MB", "63"));
        assert!(bad("WEMAILIT_HTML_WORKER_MEMORY_MB", "64"));
        assert!(bad("WEMAILIT_HTML_WORKER_MEMORY_MB", "65537"));
        assert!(bad(ALLOW_IN_PROCESS, "perhaps"));
        let set = |k: &'static str, v: &'static str| {
            Config::from_lookup(move |key| (key == k).then(|| v.into())).unwrap()
        };
        assert!(!set("WEMAILIT_HTML_WORKER", "process").html_in_process);
        assert_eq!(
            set("WEMAILIT_HTML_WORKER_MEMORY_MB", "512")
                .mail
                .options()
                .limits
                .html_worker_memory,
            512 * 1024 * 1024
        );
    }

    fn with_vars(vars: &[(&str, &str)]) -> Result<Config> {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(move |k| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }

    #[test]
    fn the_database_schema_defaults_to_server_and_is_checked() {
        assert_eq!(with_vars(&[]).unwrap().database_schema, "server");
        assert_eq!(
            with_vars(&[("WEMAILIT_DATABASE_SCHEMA", " mail_server ")])
                .unwrap()
                .database_schema,
            "mail_server"
        );
        assert_eq!(
            with_vars(&[("WEMAILIT_DATABASE_SCHEMA", "  ")])
                .unwrap()
                .database_schema,
            "server",
            "blank is the default"
        );
        for bad in [
            "Server",
            "pg_server",
            "public",
            "information_schema",
            "a-b",
            "1st",
            "x\"; DROP",
        ] {
            let err = format!(
                "{:#}",
                with_vars(&[("WEMAILIT_DATABASE_SCHEMA", bad)]).unwrap_err()
            );
            assert!(err.contains("WEMAILIT_DATABASE_SCHEMA"), "{bad}: {err}");
        }
    }

    #[test]
    fn the_mail_schema_defaults_to_mail_is_checked_and_never_the_servers() {
        assert_eq!(with_vars(&[]).unwrap().database_mail_schema, "mail");
        assert_eq!(
            with_vars(&[("WEMAILIT_DATABASE_MAIL_SCHEMA", " engine ")])
                .unwrap()
                .database_mail_schema,
            "engine"
        );
        assert_eq!(
            with_vars(&[("WEMAILIT_DATABASE_MAIL_SCHEMA", " ")])
                .unwrap()
                .database_mail_schema,
            "mail",
            "blank is the default"
        );
        for bad in [
            "Mail",
            "pg_mail",
            "public",
            "information_schema",
            "a-b",
            "1st",
            "x\"; DROP",
        ] {
            let err = format!(
                "{:#}",
                with_vars(&[("WEMAILIT_DATABASE_MAIL_SCHEMA", bad)]).unwrap_err()
            );
            assert!(
                err.contains("WEMAILIT_DATABASE_MAIL_SCHEMA"),
                "{bad}: {err}"
            );
        }
        // The same name for both stores is refused, whichever was changed.
        for vars in [
            &[("WEMAILIT_DATABASE_MAIL_SCHEMA", "server")][..],
            &[("WEMAILIT_DATABASE_SCHEMA", "mail")][..],
            &[
                ("WEMAILIT_DATABASE_SCHEMA", "wmi"),
                ("WEMAILIT_DATABASE_MAIL_SCHEMA", "wmi"),
            ][..],
        ] {
            let err = format!("{:#}", with_vars(vars).unwrap_err());
            assert!(err.contains("must be different"), "{vars:?}: {err}");
        }
    }

    #[test]
    fn an_empty_database_url_counts_as_unset() {
        for v in ["", "   "] {
            let cfg = with_vars(&[("WEMAILIT_DATABASE_URL", v)]).unwrap();
            assert!(cfg.database_url.is_none());
            let err = cfg.database(|_| None).unwrap_err().to_string();
            assert!(err.contains("WEMAILIT_DATABASE_URL is not set"), "{err}");
            assert!(err.contains("docs/install.md"), "{err}");
        }
        let err = format!(
            "{:#}",
            with_vars(&[("WEMAILIT_DATABASE_URL", "mysql://u@h/d")]).unwrap_err()
        );
        assert!(err.contains("WEMAILIT_DATABASE_URL"), "{err}");
    }

    #[test]
    fn the_password_file_wins_over_the_password_variable() {
        let dir = std::env::temp_dir().join(format!(
            "wemailit-config-test-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("password");
        std::fs::write(&file, "from-the-file\n").unwrap();
        let file_text = file.to_string_lossy().into_owned();
        let cfg = with_vars(&[
            ("WEMAILIT_DATABASE_URL", "postgres://w@db/w?sslmode=disable"),
            ("WEMAILIT_DATABASE_PASSWORD_FILE", &file_text),
            ("WEMAILIT_DATABASE_SCHEMA", "srv"),
        ])
        .unwrap();
        // The variable is looked up only when there is no file.
        let looked_up = std::cell::Cell::new(false);
        let pg = cfg
            .database(|k| {
                looked_up.set(true);
                (k == DATABASE_PASSWORD).then(|| "from-the-variable".to_owned())
            })
            .unwrap();
        assert!(!looked_up.get());
        assert!(pg.has_password());
        assert_eq!(pg.schema(), Some("srv"));
        assert!(!pg.password_came_from_url());
        // Without the file, the variable; an empty variable is no password.
        let cfg =
            with_vars(&[("WEMAILIT_DATABASE_URL", "postgres://w@db/w?sslmode=disable")]).unwrap();
        assert!(cfg
            .database(|k| (k == DATABASE_PASSWORD).then(|| "pw".to_owned()))
            .unwrap()
            .has_password());
        assert!(!cfg
            .database(|k| (k == DATABASE_PASSWORD).then(String::new))
            .unwrap()
            .has_password());
        // A missing file is an error naming the variable.
        let cfg = with_vars(&[
            ("WEMAILIT_DATABASE_URL", "postgres://w@db/w?sslmode=disable"),
            ("WEMAILIT_DATABASE_PASSWORD_FILE", "Z:/no/such/file"),
        ])
        .unwrap();
        let err = format!("{:#}", cfg.database(|_| None).unwrap_err());
        assert!(err.contains("WEMAILIT_DATABASE_PASSWORD_FILE"), "{err}");
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn the_database_url_never_shows_its_password() {
        let cfg = with_vars(&[(
            "WEMAILIT_DATABASE_URL",
            "postgres://w:hunter2secret@db.example.com:5432/w",
        )])
        .unwrap();
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("hunter2secret"), "{shown}");
        assert!(
            shown.contains("DatabaseUrl(postgres://w@db.example.com:5432/w"),
            "{shown}"
        );
        let pg = cfg.database(|_| None).unwrap();
        assert!(!format!("{pg:?}").contains("hunter2secret"));
        assert!(!pg.redacted().contains("hunter2secret"));
        let warnings = database_warnings(&pg);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("WEMAILIT_DATABASE_PASSWORD_FILE"));
    }

    #[test]
    fn plain_text_database_connections_are_warned_about_off_private_hosts() {
        let warns = |url: &str| {
            let pg = wemailit_sql::PgConfig::from_url(url).unwrap();
            database_warnings(&pg)
                .iter()
                .any(|w| w.contains("sslmode=disable"))
        };
        assert!(!warns("postgres://w@127.0.0.1/w?sslmode=disable"));
        assert!(!warns("postgres://w@[::1]/w?sslmode=disable"));
        assert!(!warns("postgres://w@localhost/w?sslmode=disable"));
        assert!(
            !warns("postgres://w@db/w?sslmode=disable"),
            "a Compose service"
        );
        assert!(warns("postgres://w@db.example.com/w?sslmode=disable"));
        assert!(warns("postgres://w@203.0.113.5/w?sslmode=disable"));
        assert!(!warns("postgres://w@db.example.com/w"));
        assert!(!warns("postgres://w@db.example.com/w?sslmode=require"));
    }

    #[test]
    fn background_sync_minutes_default_to_five_and_zero_turns_it_off() {
        let with = |v: &'static str| {
            Config::from_lookup(move |k| {
                (k == "WEMAILIT_BACKGROUND_SYNC_MINUTES").then(|| v.into())
            })
        };
        assert_eq!(
            Config::from_lookup(|_| None)
                .unwrap()
                .background_sync_minutes,
            5
        );
        assert_eq!(with("").unwrap().background_sync_minutes, 5);
        assert_eq!(with("0").unwrap().background_sync_minutes, 0);
        assert_eq!(with(" 15 ").unwrap().background_sync_minutes, 15);
        assert_eq!(with("1440").unwrap().background_sync_minutes, 1440);
        let err = with("1441").unwrap_err().to_string();
        assert!(err.contains("0 (off) to 1440"), "{err}");
        assert!(with("-1").is_err());
        assert!(with("often").is_err());
        assert!(with("2.5").is_err());
    }

    #[test]
    fn the_images_deny_list_is_checked_at_start() {
        let with = |v: &'static str| {
            Config::from_lookup(move |k| (k == "WEMAILIT_IMAGES_DENY").then(|| v.into()))
        };
        assert!(Config::from_lookup(|_| None)
            .unwrap()
            .images_deny
            .is_empty());
        assert!(with("").unwrap().images_deny.is_empty());
        let list = with(" 203.0.113.7, 198.51.100.0/24,2001:db8::/32 ")
            .unwrap()
            .images_deny;
        assert!(list.contains("203.0.113.7".parse().unwrap()));
        assert!(list.contains("198.51.100.9".parse().unwrap()));
        assert!(list.contains("2001:db8::1".parse().unwrap()));
        assert!(!list.contains("8.8.8.8".parse().unwrap()));
        for bad in ["everyone", "10.0.0.0/40", "1.2.3.4;5.6.7.8", "example.com"] {
            let err = with(bad).unwrap_err().to_string();
            assert!(err.contains("WEMAILIT_IMAGES_DENY"), "{bad}: {err}");
        }
    }

    #[test]
    fn the_import_settings_are_checked_at_start() {
        use crate::import::{OldFile, StartOptions};
        let with = |k: &'static str, v: &'static str| {
            Config::from_lookup(move |key| (key == k).then(|| v.into()))
        };
        assert_eq!(
            Config::from_lookup(|_| None).unwrap().import,
            StartOptions::default()
        );
        assert_eq!(
            with("WEMAILIT_IMPORT_WITHOUT", "mail.db")
                .unwrap()
                .import
                .without,
            Some(OldFile::MailDb)
        );
        assert_eq!(
            with("WEMAILIT_IMPORT_WITHOUT", "server.db")
                .unwrap()
                .import
                .without,
            Some(OldFile::ServerDb)
        );
        let err = with("WEMAILIT_IMPORT_WITHOUT", "both")
            .unwrap_err()
            .to_string();
        assert!(err.contains("WEMAILIT_IMPORT_WITHOUT"), "{err}");
        assert_eq!(
            with("WEMAILIT_IMPORT_SQLITE_MINUTES", " 45 ")
                .unwrap()
                .import
                .sqlite_minutes,
            Some(45)
        );
        for bad in ["0", "1441", "-1", "ten"] {
            let err = with("WEMAILIT_IMPORT_SQLITE_MINUTES", bad)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("WEMAILIT_IMPORT_SQLITE_MINUTES"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn mail_limits_default_to_the_engine_defaults_and_can_be_changed() {
        let cfg = Config::from_lookup(|_| None).unwrap();
        assert_eq!(cfg.mail, MailLimits::default());
        let o = cfg.mail.options();
        assert_eq!(o.limits.max_accounts_per_owner, 20);
        assert_eq!(o.limits.max_body_size, 64 * 1024 * 1024);
        assert_eq!(o.limits.max_attachment_download_size, 40 * 1024 * 1024);
        let cfg = Config::from_lookup(|k| match k {
            "WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER" => Some("3".into()),
            "WEMAILIT_MAIL_MAX_MESSAGE_MB" => Some("10".into()),
            "WEMAILIT_MAIL_MAX_ATTACHMENT_MB" => Some("5".into()),
            "WEMAILIT_MAILBOX_LOGIN_CONCURRENCY" => Some("2".into()),
            "WEMAILIT_MAILBOX_LOGIN_MAX_PEOPLE" => Some("50".into()),
            _ => None,
        })
        .unwrap();
        let o = cfg.mail.options();
        assert_eq!(o.limits.max_accounts_per_owner, 3);
        assert_eq!(o.limits.max_body_size, 10 * 1024 * 1024);
        assert_eq!(o.limits.max_attachment_download_size, 5 * 1024 * 1024);
        assert_eq!(o.verify_concurrency, 2);
        assert_eq!(o.max_mailbox_people, 50);
        assert_eq!(MailLimits::default().options().max_mailbox_people, 1000);
    }

    /// M2: an https public URL behind a proxy that is not trusted is refused; the
    /// local quick start and http development URLs are not.
    #[test]
    fn https_public_url_requires_trusted_proxies() {
        let with = |vars: &'static [(&'static str, &'static str)]| {
            Config::from_lookup(move |k| {
                vars.iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| (*v).to_owned())
            })
        };
        let err = with(&[("WEMAILIT_PUBLIC_URL", "https://webmail.example.com")])
            .unwrap_err()
            .to_string();
        assert!(err.contains("WEMAILIT_TRUSTED_PROXIES"), "{err}");
        assert!(with(&[
            ("WEMAILIT_PUBLIC_URL", "https://webmail.example.com"),
            ("WEMAILIT_TRUSTED_PROXIES", "127.0.0.1")
        ])
        .is_ok());
        assert!(with(&[("WEMAILIT_PUBLIC_URL", "http://localhost:8080")]).is_ok());
        let quick = with(&[]).unwrap();
        assert!(!quick.proxy_setup_unclear(), "loopback bind");
        let container = with(&[("WEMAILIT_BIND", "0.0.0.0:8080")]).unwrap();
        assert!(container.proxy_setup_unclear());
    }

    /// The default in `compose.yaml` trusts exactly the gateway of WeMailIt's own
    /// Docker network (where a reverse proxy on the host connects from through
    /// the published port), nothing broad, no other private or public address,
    /// and that gateway is the one the network in `compose.yaml` defines.
    #[test]
    fn compose_trusted_proxies_default_is_valid() {
        let compose = include_str!("../../../compose.yaml");
        let line = compose
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("WEMAILIT_TRUSTED_PROXIES:"))
            .expect("compose.yaml sets WEMAILIT_TRUSTED_PROXIES");
        let value = line
            .trim_start_matches("WEMAILIT_TRUSTED_PROXIES:")
            .trim()
            .trim_matches('"');
        let list = crate::net::TrustedProxies::parse(value).unwrap();
        assert_eq!(value, "10.252.57.1");
        assert!(list.trusts("10.252.57.1".parse().unwrap()));
        assert_eq!(list.broad_entries(), Vec::<String>::new());
        for ip in [
            "10.252.57.2",
            "10.0.0.1",
            "172.17.0.1",
            "172.18.0.1",
            "192.168.65.1",
            "203.0.113.1",
            "8.8.8.8",
            "2001:db8::1",
            "fd00::1",
        ] {
            assert!(!list.trusts(ip.parse().unwrap()), "{ip}");
        }
        // The network that makes 10.252.57.1 the gateway is defined in the file.
        assert!(
            compose.contains("subnet: 10.252.57.0/28"),
            "compose network"
        );
        assert!(compose.contains("gateway: 10.252.57.1"), "compose gateway");
    }
}
