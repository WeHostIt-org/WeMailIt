//! ManageSieve client (RFC 5804): reads and stores the Sieve scripts that hold
//! a mailbox's filter rules (see [`crate::sieve`] for the rules themselves).
//!
//! - [`ManageSieveConnector::connect`] opens a session over implicit TLS or
//!   STARTTLS (never unencrypted; a server that does not offer STARTTLS is
//!   refused), under the engine's [`ConnectPolicy`], and reads the
//!   [`Capabilities`].
//! - [`ManageSieveSession`] signs in with `AUTHENTICATE "PLAIN"` and runs
//!   `LISTSCRIPTS`, `GETSCRIPT`, `PUTSCRIPT`, `CHECKSCRIPT`, `SETACTIVE`,
//!   `HAVESPACE` and `LOGOUT`. It never deletes or renames a script.
//!
//! Errors are the engine's [`Error`]: connection failures are
//! [`Error::Connect`] with server `ManageSieve`, a refused sign-in
//! [`Error::AuthenticationFailed`] (or [`Error::AuthUnavailable`] when the
//! server cannot check it now), a refused command [`Error::CommandFailed`].
//! A script the server refuses (`PUTSCRIPT`, `CHECKSCRIPT`: `NO` without a
//! response code, or with a `QUOTA` code) is not an error but a
//! [`ScriptVerdict::Rejected`] carrying the server's message, which the
//! Filters page shows. A `NO` with any other code (`TRYLATER`,
//! `NONEXISTENT`, `ACTIVE`, an authentication-state code) is about the
//! request, not the script, and is [`Error::CommandFailed`].
//!
//! Servers from before RFC 5804 that do not re-send their capabilities after
//! STARTTLS are not supported (the session waits for them and times out);
//! Dovecot's Pigeonhole, the target, re-sends them.
//!
//! The password is held as a [`Secret`], sent only inside TLS, kept in
//! zeroized buffers, and never logged or put in an error.
//!
//! Connection limits: the session does not take a share of the engine's
//! per-owner connection limit by itself. Code in the engine that opens one
//! must hold a connection permit for as long as the session lives, as the
//! IMAP paths do.

mod wire;

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

use std::time::Duration;

use base64::Engine as _;
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use crate::config::{ServerEndpoint, TransportSecurity};
use crate::error::{server_text, Error, Result};
use crate::net::{ConnectPolicy, Dialer};
use crate::secret::Secret;
use crate::tls::{Io, TlsConfigCache};
use wire::{Command, Completion, Connection, Reply, Status, Token, MAX_TEXT_LITERAL};

/// The ManageSieve port (RFC 5804), with STARTTLS.
pub const DEFAULT_PORT: u16 = 4190;
/// The script WeMailIt creates when a mailbox has none (mockup view 4).
pub const WEMAILIT_SCRIPT: &str = "wemailit";
/// Where the previous version is kept before each save (mockup view 6,
/// decision 4). Never active.
pub const PREVIOUS_SCRIPT: &str = "wemailit-previous";
/// Largest script WeMailIt downloads or uploads. Dovecot's default limit is
/// 1 MiB.
pub const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
/// Longest script name, in bytes.
pub const MAX_SCRIPT_NAME_BYTES: usize = 256;
/// Most scripts `LISTSCRIPTS` may return.
pub const MAX_SCRIPTS: usize = 1_000;
/// Longest server message kept for display, in characters (mockup view 6,
/// decision 2).
pub const MAX_SERVER_MESSAGE_CHARS: usize = 600;

/// The time to wait for each piece of data, and to connect.
const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// The time one command may take, from sending to its completion.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// What the server announced (RFC 5804 section 1.7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Capabilities {
    /// `IMPLEMENTATION`, e.g. `Dovecot Pigeonhole` (sanitised).
    pub implementation: Option<String>,
    /// `SASL` mechanisms, upper case.
    pub sasl: Vec<String>,
    /// `SIEVE` extensions, lower case (`fileinto`, `imap4flags`, `mime`, …).
    pub sieve_extensions: Vec<String>,
    /// `STARTTLS` was offered.
    pub starttls: bool,
    /// `VERSION` (`1.0` for RFC 5804 servers; `CHECKSCRIPT` needs it).
    pub version: Option<String>,
    /// `MAXREDIRECTS`: most `redirect` actions per message, if announced.
    pub max_redirects: Option<u32>,
    /// `OWNER`, after sign-in on some servers (sanitised).
    pub owner: Option<String>,
}

impl Capabilities {
    /// Whether the server's Sieve supports `extension` (case-insensitive).
    pub fn has_extension(&self, extension: &str) -> bool {
        self.sieve_extensions
            .iter()
            .any(|e| e.eq_ignore_ascii_case(extension))
    }

    /// The extensions in `needed` the server does not list.
    pub fn missing_extensions<'a>(&self, needed: &[&'a str]) -> Vec<&'a str> {
        needed
            .iter()
            .copied()
            .filter(|n| !self.has_extension(n))
            .collect()
    }

    /// Whether `CHECKSCRIPT` exists (RFC 5804 servers, `VERSION "1.0"`).
    pub fn can_check_scripts(&self) -> bool {
        self.version.is_some()
    }

    fn from_reply(reply: &Reply) -> Result<Self> {
        let mut caps = Self::default();
        let mut seen_any = false;
        for line in &reply.lines {
            let (name, value) = match line.as_slice() {
                [Token::Str(name)] => (name, None),
                [Token::Str(name), Token::Str(value)] => (name, Some(value)),
                _ => {
                    return Err(Error::protocol(
                        "ManageSieve: the server did not send a capability list",
                    ))
                }
            };
            seen_any = true;
            let name = String::from_utf8_lossy(name).to_ascii_uppercase();
            let value = value.map(|v| String::from_utf8_lossy(v).into_owned());
            let words = |v: &Option<String>| -> Vec<String> {
                v.as_deref()
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .take(500)
                    .map(str::to_owned)
                    .collect()
            };
            match name.as_str() {
                "IMPLEMENTATION" => caps.implementation = value.as_deref().map(server_text),
                "SASL" => {
                    caps.sasl = words(&value)
                        .into_iter()
                        .map(|w| w.to_ascii_uppercase())
                        .collect();
                }
                "SIEVE" => {
                    caps.sieve_extensions = words(&value)
                        .into_iter()
                        .map(|w| w.to_ascii_lowercase())
                        .collect();
                }
                "STARTTLS" => caps.starttls = true,
                "VERSION" => caps.version = value.as_deref().map(server_text),
                "MAXREDIRECTS" => {
                    caps.max_redirects = value.as_deref().and_then(|v| v.trim().parse().ok());
                }
                "OWNER" => caps.owner = value.as_deref().map(server_text),
                _ => {}
            }
        }
        if !seen_any || reply.done.status != Status::Ok {
            return Err(Error::protocol(
                "ManageSieve: the server did not send a capability list",
            ));
        }
        Ok(caps)
    }
}

/// One script on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptInfo {
    /// Its name.
    pub name: String,
    /// Whether it is the one active script.
    pub active: bool,
}

/// The server's answer to a script it was asked to store or check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptVerdict {
    /// Accepted. `warnings` is the server's text when it answered
    /// `OK (WARNINGS)`.
    Accepted {
        /// Warnings, sanitised (see [`server_message`]).
        warnings: Option<String>,
    },
    /// Refused as invalid (`NO` without a code) or over quota (`code` is
    /// `QUOTA…`). Nothing was stored. Other refusals are errors
    /// ([`Error::CommandFailed`]).
    Rejected {
        /// The response code, e.g. `QUOTA/MAXSIZE`, if any.
        code: Option<String>,
        /// The server's message, sanitised (see [`server_message`]), e.g.
        /// `line 9: error: …`.
        message: String,
    },
}

/// The answer to `HAVESPACE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceVerdict {
    /// The script would fit.
    Enough,
    /// It would not.
    NotEnough {
        /// The response code (`QUOTA`, `QUOTA/MAXSCRIPTS`, `QUOTA/MAXSIZE`).
        code: Option<String>,
        /// The server's message, sanitised.
        message: String,
    },
}

/// Server text made safe to show as plain text: line breaks kept (as `\n`),
/// other control characters replaced by spaces, at most
/// [`MAX_SERVER_MESSAGE_CHARS`] characters.
pub fn server_message(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw).replace("\r\n", "\n");
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .take(MAX_SERVER_MESSAGE_CHARS)
        .collect();
    if text.chars().count() > MAX_SERVER_MESSAGE_CHARS {
        out.push('…');
    }
    out.trim().to_owned()
}

/// Opens ManageSieve sessions.
#[derive(Debug)]
pub struct ManageSieveConnector {
    tls: TlsConfigCache,
    dialer: Dialer,
    read_timeout: Duration,
    command_timeout: Duration,
    /// The port [`ManageSieveConnector::connect_to_mail_host`] uses:
    /// [`DEFAULT_PORT`], or a test's local listener (tests and the
    /// `test-support` feature only).
    sieve_port: u16,
}

/// How the TCP connection is opened.
#[derive(Clone, Copy)]
enum Dial<'a> {
    /// To the endpoint, under the policy's general rules.
    Endpoint,
    /// To the ManageSieve service of the account whose IMAP endpoint this is
    /// ([`crate::net::ConnectPolicy::check_managesieve`]); `true` when the
    /// account names its own filter server (checked as a mail server endpoint
    /// the person entered).
    MailHost(&'a ServerEndpoint, bool),
}

impl ManageSieveConnector {
    /// A connector that verifies certificates against the system's trust
    /// store and connects only where `policy` allows. With the server preset,
    /// port 4190 must be allowed by the administrator
    /// ([`ConnectPolicy::allow_port`] or [`ConnectPolicy::allow_endpoint`])
    /// for [`ManageSieveConnector::connect`];
    /// [`ManageSieveConnector::connect_to_mail_host`] needs no such entry.
    pub fn new(policy: ConnectPolicy) -> Self {
        Self::with_dialer(Dialer::new(policy))
    }

    /// A connector over the engine's own dialer (its policy, shared with
    /// IMAP and SMTP).
    pub(crate) fn with_dialer(dialer: Dialer) -> Self {
        Self {
            tls: TlsConfigCache::default(),
            dialer,
            read_timeout: READ_TIMEOUT,
            command_timeout: COMMAND_TIMEOUT,
            sieve_port: DEFAULT_PORT,
        }
    }

    /// Tests: trust `tls` and use short timeouts.
    #[cfg(test)]
    pub(crate) fn for_tests(tls: crate::tls::TlsSource, timeout: Duration) -> Self {
        Self {
            tls: TlsConfigCache::new(tls),
            dialer: Dialer::new(ConnectPolicy::desktop()),
            read_timeout: timeout,
            command_timeout: timeout * 3,
            sieve_port: DEFAULT_PORT,
        }
    }

    /// Replaces the TLS source (the `test-support` feature: trust a test
    /// root).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn with_tls(mut self, source: crate::tls::TlsSource) -> Self {
        self.tls = TlsConfigCache::new(source);
        self
    }

    /// TLS failures are told apart ([`crate::Error::TlsSetup`]): Detect
    /// Settings.
    #[must_use]
    pub(crate) fn with_typed_tls_failures(mut self) -> Self {
        self.tls = self.tls.typed_copy();
        self
    }

    /// Uses `port` instead of [`DEFAULT_PORT`] for the account's mail host
    /// (tests and the `test-support` feature: a local fake listener). Nothing
    /// in configuration reaches this.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub(crate) fn with_sieve_port(mut self, port: u16) -> Self {
        self.sieve_port = port;
        self
    }

    /// Replaces the dialer (tests: a fixed resolver, another policy).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_test_dialer(mut self, dialer: Dialer) -> Self {
        self.dialer = dialer;
        self
    }

    /// Connects, secures the connection and reads the capabilities. Does not
    /// sign in.
    ///
    /// # Errors
    ///
    /// [`Error::Connect`] (server `ManageSieve`) for anything that goes wrong:
    /// the policy, TCP, TLS, an endpoint without encryption or a server that
    /// does not offer STARTTLS ([`Error::Insecure`] inside), a greeting that
    /// is not a ManageSieve capability list, or no answer in time.
    pub async fn connect(&self, endpoint: &ServerEndpoint) -> Result<ManageSieveSession> {
        self.connect_inner(endpoint, Dial::Endpoint)
            .await
            .map_err(Error::connect("ManageSieve"))
    }

    /// Connects to the filter service of the account whose IMAP endpoint is
    /// `imap`: the same host, port [`DEFAULT_PORT`], STARTTLS (RFC 5804),
    /// under the policy's ManageSieve rule
    /// ([`crate::net::ConnectPolicy::check_managesieve`]): the port is allowed
    /// for this host only, and its addresses are vetted as the IMAP
    /// endpoint's.
    ///
    /// # Errors
    ///
    /// As [`ManageSieveConnector::connect`].
    pub(crate) async fn connect_to_mail_host(
        &self,
        imap: &ServerEndpoint,
    ) -> Result<ManageSieveSession> {
        let endpoint = ServerEndpoint::new(
            imap.host.trim(),
            self.sieve_port,
            TransportSecurity::StartTls,
        );
        self.connect_inner(&endpoint, Dial::MailHost(imap, false))
            .await
            .map_err(Error::connect("ManageSieve"))
    }

    /// Checks the policy's rule for `config`'s filter service before anything
    /// is resolved or stored (the port, the host; addresses are vetted on
    /// each connection).
    ///
    /// # Errors
    ///
    /// [`Error::PolicyDenied`].
    pub(crate) fn check_account(&self, config: &crate::config::AccountConfig) -> Result<()> {
        let (server, custom) = config.filter_server();
        let port = if custom { server.port } else { self.sieve_port };
        self.dialer.policy().check_managesieve(
            &server.host,
            port,
            &config.imap.host,
            config.imap.port,
            self.sieve_port,
            custom,
        )
    }

    /// Connects to the filter service of `config`'s account: its own
    /// filter server setting ([`crate::config::AccountConfig::filters`],
    /// checked and vetted as a mail server endpoint the person entered), else
    /// as [`ManageSieveConnector::connect_to_mail_host`]. Always STARTTLS.
    ///
    /// # Errors
    ///
    /// As [`ManageSieveConnector::connect`].
    pub(crate) async fn connect_for_account(
        &self,
        config: &crate::config::AccountConfig,
    ) -> Result<ManageSieveSession> {
        let (server, custom) = config.filter_server();
        if !custom {
            return self.connect_to_mail_host(&config.imap).await;
        }
        let endpoint = ServerEndpoint::new(server.host, server.port, TransportSecurity::StartTls);
        self.connect_inner(&endpoint, Dial::MailHost(&config.imap, true))
            .await
            .map_err(Error::connect("ManageSieve"))
    }

    async fn connect_inner(
        &self,
        endpoint: &ServerEndpoint,
        dial: Dial<'_>,
    ) -> Result<ManageSieveSession> {
        let insecure = || {
            Error::Insecure(
                "unencrypted ManageSieve connections are not supported; use TLS or STARTTLS".into(),
            )
        };
        if endpoint.security == TransportSecurity::None {
            return Err(insecure());
        }
        let host = endpoint.host.trim();
        let tcp = match dial {
            Dial::Endpoint => {
                self.dialer
                    .connect(host, endpoint.port, self.read_timeout)
                    .await?
            }
            Dial::MailHost(imap, custom) => {
                self.dialer
                    .connect_managesieve(
                        host,
                        endpoint.port,
                        &imap.host,
                        imap.port,
                        self.sieve_port,
                        custom,
                        self.read_timeout,
                    )
                    .await?
            }
        };
        let stream: Box<dyn Io> = match endpoint.security {
            TransportSecurity::Tls => self.handshake(host, tcp).await?,
            TransportSecurity::StartTls => {
                let mut plain = Connection::new(tcp, self.read_timeout, self.command_timeout);
                let greeting = plain.read_reply(MAX_TEXT_LITERAL).await?;
                let caps = Capabilities::from_reply(&greeting)?;
                if !caps.starttls {
                    return Err(Error::Insecure(
                        "the ManageSieve server does not offer STARTTLS".into(),
                    ));
                }
                let done = plain
                    .run(Command::new("STARTTLS"), MAX_TEXT_LITERAL)
                    .await?
                    .done;
                if done.status != Status::Ok {
                    return Err(Error::Insecure(
                        "the ManageSieve server refused STARTTLS".into(),
                    ));
                }
                let tcp = plain.into_inner()?;
                self.handshake(host, tcp).await?
            }
            TransportSecurity::None => return Err(insecure()),
        };
        // Implicit TLS: the greeting. STARTTLS: the server re-issues its
        // capabilities over TLS (RFC 5804 2.2); those from before are
        // discarded.
        ManageSieveSession::start(stream, self.read_timeout, self.command_timeout).await
    }

    async fn handshake(&self, host: &str, tcp: TcpStream) -> Result<Box<dyn Io>> {
        self.tls
            .handshake(host, "managesieve.host", tcp, self.read_timeout)
            .await
    }
}

/// A ManageSieve session over TLS.
pub struct ManageSieveSession {
    conn: Connection<Box<dyn Io>>,
    caps: Capabilities,
    authenticated: bool,
}

impl std::fmt::Debug for ManageSieveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManageSieveSession")
            .field("authenticated", &self.authenticated)
            .finish_non_exhaustive()
    }
}

impl ManageSieveSession {
    /// Reads the capability list the server sends first.
    async fn start(
        stream: Box<dyn Io>,
        read_timeout: Duration,
        command_timeout: Duration,
    ) -> Result<Self> {
        let mut conn = Connection::new(stream, read_timeout, command_timeout);
        let greeting = conn.read_reply(MAX_TEXT_LITERAL).await?;
        let caps = Capabilities::from_reply(&greeting)?;
        Ok(Self {
            conn,
            caps,
            authenticated: false,
        })
    }

    /// Tests: a session over any stream (no TLS), starting with the greeting.
    #[cfg(test)]
    pub(crate) async fn over<S>(stream: S, timeout: Duration) -> Result<Self>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        Self::start(Box::new(stream), timeout, timeout * 3).await
    }

    /// What the server announced.
    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Signs in with SASL `PLAIN` (RFC 4616), the initial response sent with
    /// the command.
    ///
    /// # Errors
    ///
    /// - [`Error::AuthenticationFailed`]: the server said `NO` (wrong user
    ///   name or password, or Sieve access is off for this mailbox).
    /// - [`Error::AuthUnavailable`]: `PLAIN` is not offered, or the server
    ///   said `NO (TRYLATER)`, `(AUTH-TOO-WEAK)`, `(ENCRYPT-NEEDED)` or
    ///   `(TRANSITION-NEEDED)`: it cannot check the password this way now.
    /// - [`Error::Protocol`]: the server sent a challenge, which PLAIN with an
    ///   initial response never needs; it is cancelled with `"*"` at once.
    /// - [`Error::InvalidConfig`]: the user name or password contains NUL
    ///   (nothing is sent).
    /// - Connection errors.
    pub async fn authenticate_plain(&mut self, user: &str, password: &Secret) -> Result<()> {
        if self.authenticated {
            return Ok(());
        }
        if !self.caps.sasl.iter().any(|m| m == "PLAIN") {
            return Err(Error::AuthUnavailable(
                "the ManageSieve server offers no supported sign-in mechanism (PLAIN)".into(),
            ));
        }
        let pass = password.expose();
        // NUL separates the parts of a PLAIN message (RFC 4616): one inside
        // either would change what the server reads.
        if user.contains('\0') {
            return Err(Error::invalid_config(
                "managesieve.user",
                "the user name contains a NUL character",
            ));
        }
        if pass.contains('\0') {
            return Err(Error::invalid_config(
                "managesieve.password",
                "the password contains a NUL character",
            ));
        }
        let mut payload: Zeroizing<Vec<u8>> =
            Zeroizing::new(Vec::with_capacity(user.len() + pass.len() + 2));
        payload.push(0);
        payload.extend_from_slice(user.as_bytes());
        payload.push(0);
        payload.extend_from_slice(pass.as_bytes());
        let encoded: Zeroizing<String> =
            Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(&*payload));
        let command = Command::with_capacity("AUTHENTICATE", encoded.len() + 32)
            .string(b"PLAIN")
            .string(encoded.as_bytes());
        drop(encoded);
        let reply = self.conn.run_sasl(command, MAX_TEXT_LITERAL).await?;
        if !reply.lines.is_empty() {
            // A SASL challenge: PLAIN with an initial response has none. It
            // was cancelled with "*" at once (`run_sasl`), and the server's
            // answer to the cancel has been read.
            return Err(Error::protocol(
                "ManageSieve: unexpected challenge during PLAIN sign-in",
            ));
        }
        let done = reply.done;
        match done.status {
            Status::Ok => {
                self.authenticated = true;
                Ok(())
            }
            Status::No => {
                let text = done
                    .text
                    .as_deref()
                    .map(|t| server_text(&String::from_utf8_lossy(t)))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "rejected by the server".to_owned());
                match done.code.as_deref() {
                    Some("TRYLATER" | "AUTH-TOO-WEAK" | "ENCRYPT-NEEDED" | "TRANSITION-NEEDED") => {
                        Err(Error::AuthUnavailable(text))
                    }
                    _ => Err(Error::AuthenticationFailed(text)),
                }
            }
            Status::Bye => Err(bye("AUTHENTICATE")),
        }
    }

    fn require_auth(&self) -> Result<()> {
        if self.authenticated {
            Ok(())
        } else {
            Err(Error::Internal("ManageSieve command before sign-in".into()))
        }
    }

    /// Lists the scripts (`LISTSCRIPTS`), at most [`MAX_SCRIPTS`].
    ///
    /// # Errors
    ///
    /// [`Error::CommandFailed`] when the server refuses, [`Error::Protocol`]
    /// for a malformed list or two active scripts, [`Error::TooMany`] for too
    /// many scripts, connection errors.
    pub async fn list_scripts(&mut self) -> Result<Vec<ScriptInfo>> {
        self.require_auth()?;
        let reply = self
            .conn
            .run(Command::new("LISTSCRIPTS"), MAX_TEXT_LITERAL)
            .await?;
        ok_or_fail(&reply.done, "LISTSCRIPTS")?;
        if reply.lines.len() > MAX_SCRIPTS {
            return Err(Error::TooMany(format!(
                "more than {MAX_SCRIPTS} filter scripts on the server"
            )));
        }
        let mut scripts = Vec::with_capacity(reply.lines.len());
        for line in &reply.lines {
            let bad = || Error::protocol("ManageSieve: malformed LISTSCRIPTS response");
            let (name, active) = match line.as_slice() {
                [Token::Str(name)] => (name, false),
                [Token::Str(name), Token::Atom(a)] if a.eq_ignore_ascii_case("ACTIVE") => {
                    (name, true)
                }
                _ => return Err(bad()),
            };
            let name = String::from_utf8(name.clone()).map_err(|_| bad())?;
            scripts.push(ScriptInfo { name, active });
        }
        if scripts.iter().filter(|s| s.active).count() > 1 {
            return Err(Error::protocol(
                "ManageSieve: the server lists more than one active script",
            ));
        }
        Ok(scripts)
    }

    /// Downloads a script (`GETSCRIPT`), at most [`MAX_SCRIPT_BYTES`]. Returns
    /// `None` when the server says it does not exist (`NO (NONEXISTENT)`).
    /// The bytes are returned exactly as stored.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for an invalid name, [`Error::CommandFailed`]
    /// for other refusals, [`Error::Protocol`] for a malformed or oversized
    /// answer, connection errors.
    pub async fn get_script(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        check_script_name(name)?;
        self.require_auth()?;
        let command = Command::new("GETSCRIPT").string(name.as_bytes());
        let reply = self.conn.run(command, MAX_SCRIPT_BYTES).await?;
        if reply.done.status == Status::No && reply.done.code.as_deref() == Some("NONEXISTENT") {
            return Ok(None);
        }
        ok_or_fail(&reply.done, "GETSCRIPT")?;
        match reply.lines.as_slice() {
            [line] => match line.as_slice() {
                [Token::Str(script)] => Ok(Some(script.clone())),
                _ => Err(Error::protocol("ManageSieve: malformed GETSCRIPT response")),
            },
            _ => Err(Error::protocol("ManageSieve: malformed GETSCRIPT response")),
        }
    }

    /// Stores a script (`PUTSCRIPT`), replacing one of the same name. The
    /// server checks it first and stores nothing if it is invalid.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for an invalid name, [`Error::TooMany`] for a
    /// script over [`MAX_SCRIPT_BYTES`], [`Error::CommandFailed`] for a
    /// refusal that is not about the script, connection errors.
    pub async fn put_script(&mut self, name: &str, script: &[u8]) -> Result<ScriptVerdict> {
        check_script_name(name)?;
        check_script_size(script)?;
        self.require_auth()?;
        let command = Command::new("PUTSCRIPT")
            .string(name.as_bytes())
            .literal(script);
        let reply = self.conn.run(command, MAX_TEXT_LITERAL).await?;
        script_verdict(&reply, "PUTSCRIPT")
    }

    /// Asks the server whether a script is valid (`CHECKSCRIPT`) without
    /// storing it. Needs an RFC 5804 server ([`Capabilities::can_check_scripts`]).
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] on an older server, otherwise as
    /// [`Self::put_script`].
    pub async fn check_script(&mut self, script: &[u8]) -> Result<ScriptVerdict> {
        check_script_size(script)?;
        self.require_auth()?;
        if !self.caps.can_check_scripts() {
            return Err(Error::Unsupported(
                "The mail server cannot check filter scripts without saving them".into(),
            ));
        }
        let command = Command::new("CHECKSCRIPT").literal(script);
        let reply = self.conn.run(command, MAX_TEXT_LITERAL).await?;
        script_verdict(&reply, "CHECKSCRIPT")
    }

    /// Makes `name` the active script (`SETACTIVE`); `None` deactivates all.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for an invalid name, [`Error::CommandFailed`]
    /// when refused (code `NONEXISTENT` for a missing script), connection
    /// errors.
    pub async fn set_active(&mut self, name: Option<&str>) -> Result<()> {
        if let Some(name) = name {
            check_script_name(name)?;
        }
        self.require_auth()?;
        let command = Command::new("SETACTIVE").string(name.unwrap_or_default().as_bytes());
        let reply = self.conn.run(command, MAX_TEXT_LITERAL).await?;
        ok_or_fail(&reply.done, "SETACTIVE")
    }

    /// Asks whether a script of `size` bytes named `name` would fit
    /// (`HAVESPACE`).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for an invalid name, [`Error::CommandFailed`]
    /// for a refusal without a quota code, connection errors.
    pub async fn have_space(&mut self, name: &str, size: u64) -> Result<SpaceVerdict> {
        check_script_name(name)?;
        self.require_auth()?;
        let command = Command::new("HAVESPACE")
            .string(name.as_bytes())
            .number(size);
        let reply = self.conn.run(command, MAX_TEXT_LITERAL).await?;
        let done = &reply.done;
        match done.status {
            Status::Ok => Ok(SpaceVerdict::Enough),
            Status::No if done.code.as_deref().is_some_and(|c| c.starts_with("QUOTA")) => {
                Ok(SpaceVerdict::NotEnough {
                    code: done.code.clone(),
                    message: server_message(done.text.as_deref().unwrap_or_default()),
                })
            }
            _ => ok_or_fail(done, "HAVESPACE").map(|()| SpaceVerdict::Enough),
        }
    }

    /// Ends the session (`LOGOUT`). Errors are ignored: the connection is
    /// closed either way.
    pub async fn logout(mut self) {
        if !self.conn.is_broken() {
            let _ = self
                .conn
                .run(Command::new("LOGOUT"), MAX_TEXT_LITERAL)
                .await;
        }
    }
}

/// `OK`, or the refusal as [`Error::CommandFailed`] (`BYE` as a closed
/// connection).
fn ok_or_fail(done: &Completion, command: &'static str) -> Result<()> {
    match done.status {
        Status::Ok => Ok(()),
        Status::No => Err(Error::CommandFailed {
            command,
            code: done.code.clone(),
            reason: server_text(&String::from_utf8_lossy(
                done.text.as_deref().unwrap_or_default(),
            )),
        }),
        Status::Bye => Err(bye(command)),
    }
}

fn bye(command: &'static str) -> Error {
    tracing::debug!(command, "ManageSieve server closed the session");
    Error::Io {
        context: "talking to the ManageSieve server",
        message: "the server closed the session (BYE)".into(),
    }
}

fn script_verdict(reply: &Reply, command: &'static str) -> Result<ScriptVerdict> {
    let done = &reply.done;
    let message = || server_message(done.text.as_deref().unwrap_or_default());
    match done.status {
        Status::Ok => Ok(ScriptVerdict::Accepted {
            warnings: (done.code.as_deref() == Some("WARNINGS"))
                .then(message)
                .filter(|m| !m.is_empty()),
        }),
        // A NO without a code is about the script (RFC 5804 2.6: errors in
        // it), and so is a quota code. Any other code (TRYLATER, NONEXISTENT,
        // ACTIVE, an authentication-state code, …) is about the request or
        // the server, not the script.
        Status::No if script_refusal(done.code.as_deref()) => Ok(ScriptVerdict::Rejected {
            code: done.code.clone(),
            message: message(),
        }),
        Status::No => {
            ok_or_fail(done, command).map(|()| ScriptVerdict::Accepted { warnings: None })
        }
        Status::Bye => Err(bye(command)),
    }
}

/// Whether a `NO` with this code is a verdict on the script: no code (errors
/// in the script) or a quota code (`QUOTA`, `QUOTA/MAXSIZE`, …).
fn script_refusal(code: Option<&str>) -> bool {
    match code {
        None => true,
        Some(code) => code == "QUOTA" || code.starts_with("QUOTA/"),
    }
}

/// RFC 5804 section 1.6: no control characters, not empty, and short.
pub(crate) fn check_script_name(name: &str) -> Result<()> {
    let bad = |reason: &str| Err(Error::invalid_config("managesieve.script", reason));
    if name.is_empty() {
        return bad("the script name is empty");
    }
    if name.len() > MAX_SCRIPT_NAME_BYTES {
        return bad("the script name is too long");
    }
    if name
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return bad("the script name contains a control character");
    }
    Ok(())
}

fn check_script_size(script: &[u8]) -> Result<()> {
    if script.len() > MAX_SCRIPT_BYTES {
        return Err(Error::TooMany(format!(
            "the filter script is larger than {MAX_SCRIPT_BYTES} bytes"
        )));
    }
    Ok(())
}
