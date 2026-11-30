//! [`PgConfig`]: where the database is, how to authenticate, and TLS.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio_postgres_rustls::MakeRustlsConnect;
use zeroize::Zeroizing;

use crate::error::PgError;
use crate::{Error, Result};

fn config_error(message: impl Into<String>) -> Error {
    Error::Config(message.into())
}

/// How the connection uses TLS (a subset of libpq's `sslmode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SslMode {
    /// No TLS. Only for a private network (the Compose network) or loopback.
    Disable,
    /// TLS, but the server's certificate is not checked (protects against
    /// passive listeners only, as libpq's `require`). The handshake
    /// signatures are still verified.
    Require,
    /// TLS, with the certificate checked against the system trust store (or
    /// the `sslrootcert` file) and the host name. The default.
    #[default]
    VerifyFull,
}

impl SslMode {
    /// Parses `disable`, `require` or `verify-full`.
    ///
    /// # Errors
    ///
    /// Any other value (libpq's `allow`, `prefer` and `verify-ca` are not
    /// offered: they either fall back to plain text or skip the host check).
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "disable" => Ok(Self::Disable),
            "require" => Ok(Self::Require),
            "verify-full" => Ok(Self::VerifyFull),
            _ => Err(config_error(
                "sslmode must be disable, require or verify-full",
            )),
        }
    }

    /// The libpq spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Require => "require",
            Self::VerifyFull => "verify-full",
        }
    }
}

/// Checks a schema name: 1-63 bytes of lowercase ASCII letters, digits and
/// underscores, starting with a letter or underscore, and not starting with
/// `pg_` (reserved by PostgreSQL). Such a name needs no quoting rules beyond
/// the double quotes this crate adds.
///
/// # Errors
///
/// [`Error::Config`] for any other name.
pub fn validate_schema_name(name: &str) -> Result<()> {
    let b = name.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 63
        && (b[0].is_ascii_lowercase() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
        && !name.starts_with("pg_");
    if ok {
        Ok(())
    } else {
        Err(config_error(
            "a schema name must be 1-63 lowercase letters, digits or underscores, \
             start with a letter or underscore, and not start with pg_",
        ))
    }
}

/// Where and how to connect to PostgreSQL.
///
/// The password lives in a zeroizing string; `Debug` and
/// [`PgConfig::redacted`] never show it.
#[derive(Clone)]
pub struct PgConfig {
    host: String,
    port: u16,
    database: String,
    user: String,
    password: Option<Zeroizing<String>>,
    password_in_url: bool,
    sslmode: SslMode,
    root_cert_file: Option<PathBuf>,
    schema: Option<String>,
    application_name: String,
    connect_timeout: Duration,
    statement_timeout: Option<Duration>,
    lock_timeout: Option<Duration>,
    idle_in_transaction_timeout: Option<Duration>,
}

/// The default lock timeout: long enough for any honest writer, short
/// enough that a lock held for ever (a stuck session, a hostile
/// `pg_advisory_lock` on the writer's key) cannot hang the server.
pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(60);

/// TCP keepalive: first probe after this much silence...
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
/// ...then one probe every this often...
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// ...and the connection is dead after this many unanswered probes (not
/// settable on Windows, whose default is 10).
const KEEPALIVE_RETRIES: u32 = 3;
/// Unacknowledged data older than this ends the connection (Linux only).
const TCP_USER_TIMEOUT: Duration = Duration::from_secs(60);

/// The most a password file may hold.
const PASSWORD_FILE_LIMIT: u64 = 4096;

impl fmt::Debug for PgConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("password_in_url", &self.password_in_url)
            .field("sslmode", &self.sslmode)
            .field("root_cert_file", &self.root_cert_file)
            .field("schema", &self.schema)
            .field("application_name", &self.application_name)
            .field("connect_timeout", &self.connect_timeout)
            .field("statement_timeout", &self.statement_timeout)
            .field("lock_timeout", &self.lock_timeout)
            .field(
                "idle_in_transaction_timeout",
                &self.idle_in_transaction_timeout,
            )
            .finish()
    }
}

impl fmt::Display for PgConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

fn decode(part: &str, what: &str) -> Result<String> {
    percent_encoding::percent_decode_str(part)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| config_error(format!("the database URL's {what} is not valid UTF-8")))
}

/// Characters escaped in [`PgConfig::redacted`]: controls, space and the
/// URL's own delimiters, so a decoded user or database name cannot forge a
/// log line or a different URL.
const URL_PART: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'@')
    .add(b'/')
    .add(b':')
    .add(b'?')
    .add(b'#')
    .add(b'%')
    .add(b'[')
    .add(b']');

fn escaped(part: &str) -> percent_encoding::PercentEncode<'_> {
    percent_encoding::utf8_percent_encode(part, URL_PART)
}

/// Whether an unknown URL parameter's name may be repeated in an error: a
/// short lowercase word only. Anything else may be the tail of a password
/// pasted without percent-encoding (`u:p@ss?w0rd@h/d`).
fn showable_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

impl PgConfig {
    /// A configuration with the defaults: `verify-full`, no password, no
    /// schema, application name `wemailit`, connect timeout 10 s, lock
    /// timeout [`DEFAULT_LOCK_TIMEOUT`], no statement timeout.
    pub fn new(host: &str, port: u16, database: &str, user: &str) -> Self {
        Self {
            host: host.to_owned(),
            port,
            database: database.to_owned(),
            user: user.to_owned(),
            password: None,
            password_in_url: false,
            sslmode: SslMode::VerifyFull,
            root_cert_file: None,
            schema: None,
            application_name: "wemailit".to_owned(),
            connect_timeout: Duration::from_secs(10),
            statement_timeout: None,
            lock_timeout: Some(DEFAULT_LOCK_TIMEOUT),
            idle_in_transaction_timeout: None,
        }
    }

    /// Parses `postgres://user[:password]@host[:port]/database?sslmode=…`.
    /// Accepted query parameters: `sslmode` (`disable`, `require`,
    /// `verify-full`; default `verify-full`), `sslrootcert` (a PEM file
    /// trusted instead of the system store), `application_name` and
    /// `connect_timeout` (seconds). `sslrootcert` needs `sslmode=verify-full`
    /// (libpq would verify the chain under `require` with a root file; this
    /// crate refuses the combination rather than silently not verifying). A
    /// password in the URL is accepted ([`PgConfig::password_came_from_url`]
    /// tells the caller to warn), but a password file is preferred. The
    /// database defaults to the user name.
    ///
    /// # Errors
    ///
    /// [`Error::Config`]; the message never repeats the URL, and names an
    /// unknown parameter only when the name is a short lowercase word.
    pub fn from_url(text: &str) -> Result<Self> {
        let url = url::Url::parse(text.trim())
            .map_err(|_| config_error("the database URL is not a valid URL"))?;
        if !matches!(url.scheme(), "postgres" | "postgresql") {
            return Err(config_error("the database URL must start with postgres://"));
        }
        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| config_error("the database URL has no host"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let user = decode(url.username(), "user name")?;
        if user.is_empty() {
            return Err(config_error("the database URL has no user name"));
        }
        let path = url.path().trim_start_matches('/');
        if path.contains('/') {
            return Err(config_error(
                "the database URL's path must be just the database name",
            ));
        }
        let database = if path.is_empty() {
            user.clone()
        } else {
            decode(path, "database name")?
        };
        let mut config = Self::new(
            &decode(host, "host")?,
            url.port().unwrap_or(5432),
            &database,
            &user,
        );
        if let Some(password) = url.password() {
            config.password = Some(Zeroizing::new(decode(password, "password")?));
            config.password_in_url = true;
        }
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "sslmode" => config.sslmode = SslMode::parse(&value)?,
                "sslrootcert" => config.root_cert_file = Some(PathBuf::from(value.as_ref())),
                "application_name" => config.application_name = value.into_owned(),
                "connect_timeout" => {
                    let secs: u64 = value.parse().map_err(|_| {
                        config_error("connect_timeout must be a whole number of seconds")
                    })?;
                    config.connect_timeout = Duration::from_secs(secs.max(1));
                }
                other => {
                    let name = if showable_name(other) {
                        format!(" {other:?}")
                    } else {
                        String::new()
                    };
                    return Err(config_error(format!(
                        "unknown database URL parameter{name} (known: sslmode, sslrootcert, \
                         application_name, connect_timeout); a password with @, ? or # \
                         must be percent-encoded"
                    )));
                }
            }
        }
        config.check_root_cert()?;
        Ok(config)
    }

    fn check_root_cert(&self) -> Result<()> {
        if self.root_cert_file.is_some() && self.sslmode != SslMode::VerifyFull {
            return Err(config_error(
                "sslrootcert needs sslmode=verify-full (with require the certificate \
                 would not be checked)",
            ));
        }
        Ok(())
    }

    /// Reads the password from a file (the whole file, without a leading
    /// UTF-8 byte order mark and trailing line breaks), as Docker and Compose
    /// secrets provide it.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, is larger than 4 KiB, is not UTF-8 or
    /// is empty. The message names the path, never the contents.
    pub fn with_password_file(mut self, path: impl AsRef<Path>) -> Result<Self> {
        use std::io::Read as _;
        let path = path.as_ref();
        let cannot = |e: std::io::Error| {
            config_error(format!(
                "cannot read the database password file {}: {}",
                path.display(),
                e.kind()
            ))
        };
        let mut bytes = Zeroizing::new(Vec::new());
        std::fs::File::open(path)
            .map_err(cannot)?
            .take(PASSWORD_FILE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        if bytes.len() as u64 > PASSWORD_FILE_LIMIT {
            return Err(config_error(format!(
                "the database password file {} is larger than {PASSWORD_FILE_LIMIT} bytes",
                path.display()
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            config_error(format!(
                "the database password file {} is not UTF-8",
                path.display()
            ))
        })?;
        // PowerShell's `Out-File -Encoding utf8` writes a byte order mark.
        let text = text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return Err(config_error(format!(
                "the database password file {} is empty",
                path.display()
            )));
        }
        self.password = Some(Zeroizing::new(text.to_owned()));
        Ok(self)
    }

    /// Sets the password directly.
    #[must_use]
    pub fn with_password(mut self, password: Zeroizing<String>) -> Self {
        self.password = Some(password);
        self
    }

    /// The default `statement_timeout` of every connection (`None`, the
    /// default: no limit). Sent at connect as a startup option;
    /// [`crate::Conn::set_statement_timeout`] changes it per connection.
    ///
    /// A statement timeout and [`crate::Conn::watch`] cancels on the same
    /// connection get along only when the timeout is well above one second
    /// (the settling statement of a late cancel waits up to a second) and the
    /// server's messages are in English (a timeout is told apart from a
    /// cancel request by its message; otherwise it counts as a consumed
    /// cancel, and a request still on its way can stop the next statement).
    #[must_use]
    pub fn with_statement_timeout(mut self, limit: Option<Duration>) -> Self {
        self.statement_timeout = limit;
        self
    }

    /// The `idle_in_transaction_session_timeout` of every connection (`None`,
    /// the default: the server's setting). PostgreSQL ends a session that
    /// sits inside a transaction doing nothing for longer, which releases
    /// the locks a crashed or cut-off client left held.
    #[must_use]
    pub fn with_idle_in_transaction_timeout(mut self, limit: Option<Duration>) -> Self {
        self.idle_in_transaction_timeout = limit;
        self
    }

    /// The default `lock_timeout` of every connection
    /// ([`DEFAULT_LOCK_TIMEOUT`] unless set; `None`: wait for ever). It also
    /// bounds the advisory-lock wait of [`crate::Conn::write_immediate`].
    #[must_use]
    pub fn with_lock_timeout(mut self, limit: Option<Duration>) -> Self {
        self.lock_timeout = limit;
        self
    }

    /// Sets the schema: after connecting, `SET search_path` to it, so SQL
    /// stays unqualified. Validated with [`validate_schema_name`] at connect.
    #[must_use]
    pub fn with_schema(mut self, schema: &str) -> Self {
        self.schema = Some(schema.to_owned());
        self
    }

    /// Sets the database name.
    #[must_use]
    pub fn with_database(mut self, database: &str) -> Self {
        database.clone_into(&mut self.database);
        self
    }

    /// Sets the TLS mode.
    #[must_use]
    pub fn with_sslmode(mut self, sslmode: SslMode) -> Self {
        self.sslmode = sslmode;
        self
    }

    /// Trusts the certificates in this PEM file instead of the system trust
    /// store (`verify-full` only).
    #[must_use]
    pub fn with_root_cert_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.root_cert_file = Some(path.into());
        self
    }

    /// Sets the `application_name` shown in `pg_stat_activity`.
    #[must_use]
    pub fn with_application_name(mut self, name: &str) -> Self {
        name.clone_into(&mut self.application_name);
        self
    }

    /// Sets the connect timeout.
    #[must_use]
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// The host.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The database name.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// The user name.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The TLS mode.
    pub fn sslmode(&self) -> SslMode {
        self.sslmode
    }

    /// The schema, if one is set.
    pub fn schema(&self) -> Option<&str> {
        self.schema.as_deref()
    }

    /// True when a password is configured.
    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    /// True when the URL carried a password (the caller should warn: URLs
    /// end up in process listings and shell histories). It stays true when
    /// a password file or [`PgConfig::with_password`] replaced it, since the
    /// secret is still in the URL.
    pub fn password_came_from_url(&self) -> bool {
        self.password_in_url
    }

    /// The configuration as a URL without the password, for logs:
    /// `postgres://user@host:port/database?sslmode=…`. The user, host and
    /// database are percent-encoded, so a name with a line break or `@`
    /// cannot forge a log line.
    pub fn redacted(&self) -> String {
        let ipv6 = self.host.contains(':')
            && self
                .host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
        let host = if ipv6 {
            format!("[{}]", self.host)
        } else {
            escaped(&self.host).to_string()
        };
        format!(
            "postgres://{}@{host}:{}/{}?sslmode={}",
            escaped(&self.user),
            self.port,
            escaped(&self.database),
            self.sslmode.as_str()
        )
    }

    /// Builds the TLS connector for the configured mode.
    pub(crate) fn tls(&self) -> Result<Tls> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls_error = |e: rustls::Error| config_error(format!("TLS: {e}"));
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(tls_error)?;
        self.check_root_cert()?;
        let config = match self.sslmode {
            SslMode::Disable => return Ok(Tls::None),
            SslMode::Require => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(EncryptOnly(provider)))
                .with_no_client_auth(),
            SslMode::VerifyFull => match &self.root_cert_file {
                Some(path) => {
                    let mut roots = RootCertStore::empty();
                    let certs = CertificateDer::pem_file_iter(path).map_err(|_| {
                        config_error(format!(
                            "cannot read the sslrootcert file {}",
                            path.display()
                        ))
                    })?;
                    for cert in certs {
                        let cert = cert.map_err(|_| {
                            config_error(format!(
                                "the sslrootcert file {} has a bad certificate",
                                path.display()
                            ))
                        })?;
                        roots.add(cert).map_err(tls_error)?;
                    }
                    if roots.is_empty() {
                        return Err(config_error(format!(
                            "the sslrootcert file {} has no certificates",
                            path.display()
                        )));
                    }
                    builder.with_root_certificates(roots).with_no_client_auth()
                }
                None => builder
                    .with_platform_verifier()
                    .map_err(|e| config_error(format!("loading the system trust store: {e}")))?
                    .with_no_client_auth(),
            },
        };
        Ok(Tls::Rustls(MakeRustlsConnect::new(config)))
    }

    /// The startup `options`: the session defaults for timeouts, and the
    /// server side of the TCP keepalive (so the server, too, notices a client
    /// that vanished without a reset within about a minute and a half, rather
    /// than the operating system's two hours, and ends its transaction).
    /// Integers formatted here and fixed names only.
    fn startup_options(&self) -> String {
        let mut options = Vec::new();
        for (name, limit) in [
            ("statement_timeout", self.statement_timeout),
            ("lock_timeout", self.lock_timeout),
            (
                "idle_in_transaction_session_timeout",
                self.idle_in_transaction_timeout,
            ),
        ] {
            if let Some(limit) = limit {
                let ms = limit.as_millis().clamp(1, i32::MAX as u128);
                options.push(format!("-c {name}={ms}"));
            }
        }
        options.push(format!(
            "-c tcp_keepalives_idle={}",
            KEEPALIVE_IDLE.as_secs()
        ));
        options.push(format!(
            "-c tcp_keepalives_interval={}",
            KEEPALIVE_INTERVAL.as_secs()
        ));
        options.push(format!("-c tcp_keepalives_count={KEEPALIVE_RETRIES}"));
        options.join(" ")
    }

    /// Opens the client connection (no schema yet).
    ///
    /// Authentication: with TLS on (`require`, `verify-full`) channel
    /// binding is required, so only SCRAM-SHA-256-PLUS bound to this TLS
    /// session is accepted. A server (or someone answering in its place)
    /// that asks for a clear-text or MD5 password, plain SCRAM, or no
    /// password at all is refused before the password is sent
    /// (tokio-postgres `connect_raw::authenticate`). The server certificate
    /// must be signed with RSA or ECDSA (SHA-1/256/384/512) for binding to
    /// work; an Ed25519 certificate has no binding and is refused. Only an
    /// explicit `sslmode=disable` allows other methods, for a private
    /// network or loopback.
    ///
    /// Dead links: TCP keepalive probes after 30 s of silence, every 10 s,
    /// dead after 3 unanswered (the count is not settable on Windows, where
    /// the system's 10 apply), `TCP_USER_TIMEOUT` 60 s on Linux, and the
    /// connect timeout; the server side gets the same keepalive settings.
    /// These and the session's timeout defaults go in as startup options.
    pub(crate) fn open(&self) -> Result<(postgres::Client, Tls)> {
        let tls = self.tls()?;
        let mut pc = postgres::Config::new();
        pc.host(&self.host)
            .port(self.port)
            .user(&self.user)
            .dbname(&self.database)
            .application_name(&self.application_name)
            .connect_timeout(self.connect_timeout)
            .keepalives(true)
            .keepalives_idle(KEEPALIVE_IDLE)
            .keepalives_interval(KEEPALIVE_INTERVAL)
            .keepalives_retries(KEEPALIVE_RETRIES)
            .tcp_user_timeout(TCP_USER_TIMEOUT)
            // Server notices can carry message text; do not pass them to `log`.
            .notice_callback(|_notice| {})
            .ssl_mode(match self.sslmode {
                SslMode::Disable => postgres::config::SslMode::Disable,
                SslMode::Require | SslMode::VerifyFull => postgres::config::SslMode::Require,
            })
            .channel_binding(match self.sslmode {
                SslMode::Disable => postgres::config::ChannelBinding::Prefer,
                SslMode::Require | SslMode::VerifyFull => postgres::config::ChannelBinding::Require,
            });
        let options = self.startup_options();
        if !options.is_empty() {
            pc.options(&options);
        }
        if let Some(password) = &self.password {
            // postgres keeps its own (non-zeroizing) copy until `pc` drops below.
            pc.password(password.as_bytes());
        }
        let result = match &tls {
            Tls::None => pc.connect(postgres::NoTls),
            Tls::Rustls(connector) => pc.connect(connector.clone()),
        };
        drop(pc);
        let client = result.map_err(|e| Error::from(PgError::new(&e, false)))?;
        Ok((client, tls))
    }
}

/// The TLS connector of a connection, kept for cancel requests.
#[derive(Clone)]
pub(crate) enum Tls {
    None,
    Rustls(MakeRustlsConnect),
}

/// `sslmode=require`: any certificate is accepted (as libpq does), but the
/// handshake signatures are verified, so the session key really belongs to
/// whoever holds that certificate's key.
#[derive(Debug)]
struct EncryptOnly(Arc<CryptoProvider>);

impl ServerCertVerifier for EncryptOnly {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let c = PgConfig::from_url("postgres://wemailit@db:5432/wemailit?sslmode=disable").unwrap();
        assert_eq!(
            (c.host(), c.port(), c.database(), c.user()),
            ("db", 5432, "wemailit", "wemailit")
        );
        assert_eq!(c.sslmode(), SslMode::Disable);
        assert!(!c.has_password());

        let c = PgConfig::from_url("postgresql://u%40x@127.0.0.1/my%20db").unwrap();
        assert_eq!(
            (c.host(), c.port(), c.database(), c.user()),
            ("127.0.0.1", 5432, "my db", "u@x")
        );
        assert_eq!(
            c.sslmode(),
            SslMode::VerifyFull,
            "verify-full is the default"
        );

        let c = PgConfig::from_url("postgres://u@[::1]:6000").unwrap();
        assert_eq!((c.host(), c.port(), c.database()), ("::1", 6000, "u"));
        assert_eq!(
            c.redacted(),
            "postgres://u@[::1]:6000/u?sslmode=verify-full"
        );

        let c = PgConfig::from_url(
            "postgres://u@h/d?sslmode=verify-full&sslrootcert=/ca.pem&application_name=x&connect_timeout=3",
        )
        .unwrap();
        assert_eq!(c.connect_timeout, Duration::from_secs(3));
        assert_eq!(c.application_name, "x");
        assert_eq!(c.root_cert_file.as_deref(), Some(Path::new("/ca.pem")));
    }

    #[test]
    fn refuses_bad_urls_without_echoing_them() {
        for bad in [
            "mysql://u:pw-secret@h/d",
            "postgres://h/d",
            "postgres://u:pw-secret@h/d/e",
            "postgres://u:pw-secret@h/d?sslmode=prefer",
            "postgres://u:pw-secret@h/d?sslmode=verify-ca",
            "postgres://u:pw-secret@h/d?password=pw-secret",
            "postgres://u:pw-secret@h/d?connect_timeout=soon",
            "not a url pw-secret",
        ] {
            let e = PgConfig::from_url(bad).expect_err(bad).to_string();
            assert!(!e.contains("pw-secret"), "{bad}: {e}");
        }
    }

    #[test]
    fn passwords_never_show() {
        let c = PgConfig::from_url("postgres://u:pw-secret@h/d").unwrap();
        assert!(c.has_password() && c.password_came_from_url());
        let shown = format!("{c:?} {c} {}", c.redacted());
        assert!(!shown.contains("pw-secret"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[test]
    fn password_files() {
        let dir = std::env::temp_dir().join(format!("wemailit-sql-pw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pw.txt");
        std::fs::write(&file, "s3cret value\r\n").unwrap();
        let c = PgConfig::new("h", 1, "d", "u")
            .with_password_file(&file)
            .unwrap();
        assert_eq!(
            c.password.as_deref().map(String::as_str),
            Some("s3cret value")
        );
        assert!(!c.password_came_from_url());

        std::fs::write(&file, "\n").unwrap();
        let e = PgConfig::new("h", 1, "d", "u")
            .with_password_file(&file)
            .unwrap_err();
        assert!(e.to_string().contains("empty"), "{e}");
        let e = PgConfig::new("h", 1, "d", "u")
            .with_password_file(dir.join("missing"))
            .unwrap_err();
        assert!(e.to_string().contains("cannot read"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sslrootcert_needs_verify_full() {
        // L4: with require the file would be ignored; refuse instead.
        for bad in [
            "postgres://u@h/d?sslmode=require&sslrootcert=/ca.pem",
            "postgres://u@h/d?sslrootcert=/ca.pem&sslmode=disable",
        ] {
            let e = PgConfig::from_url(bad).expect_err(bad).to_string();
            assert!(e.contains("verify-full"), "{e}");
        }
        let built = PgConfig::new("h", 1, "d", "u")
            .with_root_cert_file("/ca.pem")
            .with_sslmode(SslMode::Require);
        assert!(built.tls().is_err());
    }

    #[test]
    fn unknown_parameters_are_named_only_when_harmless() {
        // L5: a password with `?` pasted unencoded puts its tail in the query.
        let e = PgConfig::from_url("postgres://u:p@ss?w0rd@h/d")
            .unwrap_err()
            .to_string();
        assert!(!e.contains("w0rd"), "{e}");
        assert!(e.contains("percent-encoded"), "{e}");
        let e = PgConfig::from_url("postgres://u@h/d?sslcert=x")
            .unwrap_err()
            .to_string();
        assert!(e.contains("\"sslcert\""), "{e}");
    }

    #[test]
    fn url_password_warning_survives_a_password_file() {
        // L6.
        let dir = std::env::temp_dir().join(format!("wemailit-sql-pw6-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pw.txt");
        std::fs::write(&file, "from-file").unwrap();
        let c = PgConfig::from_url("postgres://u:secret@h/d")
            .unwrap()
            .with_password_file(&file)
            .unwrap();
        assert!(c.password_came_from_url());
        assert_eq!(c.password.as_deref().map(String::as_str), Some("from-file"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn password_files_are_bounded_and_lose_a_bom() {
        // L9.
        let dir = std::env::temp_dir().join(format!("wemailit-sql-pw9-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pw.txt");
        std::fs::write(&file, "\u{feff}s3cret\r\n").unwrap();
        let c = PgConfig::new("h", 1, "d", "u")
            .with_password_file(&file)
            .unwrap();
        assert_eq!(c.password.as_deref().map(String::as_str), Some("s3cret"));
        std::fs::write(&file, "x".repeat(4097)).unwrap();
        let e = PgConfig::new("h", 1, "d", "u")
            .with_password_file(&file)
            .unwrap_err()
            .to_string();
        assert!(e.contains("larger than 4096"), "{e}");
        assert!(!e.contains("xxxx"), "{e}");
        std::fs::write(&file, "x".repeat(4096)).unwrap();
        assert!(PgConfig::new("h", 1, "d", "u")
            .with_password_file(&file)
            .is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn redacted_escapes_names() {
        // L11: a decoded line break or `@` cannot forge a log line or URL.
        let c = PgConfig::from_url("postgres://u%0Ainjected%40x@h/d%2Fe%20f").unwrap();
        assert_eq!(
            c.redacted(),
            "postgres://u%0Ainjected%40x@h:5432/d%2Fe%20f?sslmode=verify-full"
        );
        assert!(!c.to_string().contains('\n'));
    }

    #[test]
    fn timeouts_become_startup_options() {
        const KEEPALIVE: &str =
            "-c tcp_keepalives_idle=30 -c tcp_keepalives_interval=10 -c tcp_keepalives_count=3";
        let c = PgConfig::new("h", 1, "d", "u");
        assert_eq!(
            c.startup_options(),
            format!("-c lock_timeout=60000 {KEEPALIVE}")
        );
        let c = c
            .with_lock_timeout(None)
            .with_statement_timeout(Some(Duration::from_millis(1500)));
        assert_eq!(
            c.startup_options(),
            format!("-c statement_timeout=1500 {KEEPALIVE}")
        );
        let c = c
            .with_statement_timeout(None)
            .with_idle_in_transaction_timeout(Some(Duration::from_secs(60)));
        assert_eq!(
            c.startup_options(),
            format!("-c idle_in_transaction_session_timeout=60000 {KEEPALIVE}")
        );
        let c = c.with_idle_in_transaction_timeout(None);
        assert_eq!(c.startup_options(), KEEPALIVE);
    }

    #[test]
    fn schema_names() {
        for good in [
            "mail",
            "server",
            "_x",
            "t1764300000_1234_1_mail",
            &"a".repeat(63),
        ] {
            assert!(validate_schema_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Mail",
            "1abc",
            "pg_temp",
            "a-b",
            "a b",
            "a\"b",
            "mail;drop",
            "ä",
            &"a".repeat(64),
        ] {
            assert!(validate_schema_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tls_connectors_build_for_every_mode() {
        let base = PgConfig::new("db.example.org", 5432, "d", "u");
        assert!(matches!(
            base.clone().with_sslmode(SslMode::Disable).tls().unwrap(),
            Tls::None
        ));
        assert!(matches!(
            base.clone().with_sslmode(SslMode::Require).tls().unwrap(),
            Tls::Rustls(_)
        ));
        // verify-full with the platform verifier (the system trust store).
        assert!(matches!(base.clone().tls().unwrap(), Tls::Rustls(_)));
        // verify-full with a root file that does not exist: a clear error.
        let e = base
            .clone()
            .with_root_cert_file("Z:/no/such/ca.pem")
            .tls()
            .err()
            .unwrap();
        assert!(e.to_string().contains("sslrootcert"), "{e}");

        // verify-full with a real PEM root file.
        let dir = std::env::temp_dir().join(format!("wemailit-sql-ca-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ca = rcgen::generate_simple_self_signed(vec!["db.example.org".into()]).unwrap();
        let pem = dir.join("ca.pem");
        std::fs::write(&pem, ca.cert.pem()).unwrap();
        assert!(matches!(
            base.clone().with_root_cert_file(&pem).tls().unwrap(),
            Tls::Rustls(_)
        ));
        std::fs::write(&pem, "not a certificate").unwrap();
        let e = base.with_root_cert_file(&pem).tls().err().unwrap();
        assert!(e.to_string().contains("no certificates"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
