//! SMTP submission client: connect (implicit TLS or STARTTLS), `EHLO`, `AUTH PLAIN` /
//! `AUTH LOGIN`, and one mail transaction with per-recipient results.
//!
//! Commands are traced by verb only; credential buffers are zeroized.

use std::fmt::Write as _;
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::{timeout, timeout_at, Instant};
use zeroize::Zeroizing;

use crate::compose::Composed;
use crate::config::{ServerEndpoint, TransportSecurity};
use crate::error::{server_text, short_reason, Error, Result};
use crate::model::RejectedRecipient;
use crate::net::{ConnectionPermit, Dialer};
use crate::secret::Secret;
use crate::tls::{Io, TlsConfigCache};

/// Longest reply line accepted (RFC 5321 allows 512; servers are sometimes generous).
const MAX_LINE: usize = 8 * 1024;
/// Most lines in one multi-line reply.
const MAX_LINES: usize = 256;

/// A server reply: the code and its text lines (sanitised).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub code: u16,
    pub lines: Vec<String>,
}

impl Reply {
    fn positive(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// All lines joined, sanitised and truncated.
    pub fn text(&self) -> String {
        server_text(&self.lines.join(" "))
    }

    fn rejected(&self, stage: &'static str) -> Error {
        Error::SmtpRejected {
            stage,
            code: self.code,
            reason: self.text(),
        }
    }
}

/// Framing: CRLF lines out, (multi-line) replies in.
struct Wire<S> {
    stream: BufReader<S>,
    timeout: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Wire<S> {
    fn new(stream: S, timeout: Duration) -> Self {
        Self {
            stream: BufReader::new(stream),
            timeout,
        }
    }

    /// Returns the stream. Fails if the server already sent unread data: after
    /// `STARTTLS` that would be plaintext injected ahead of the TLS handshake.
    fn into_inner(self) -> Result<S> {
        if !self.stream.buffer().is_empty() {
            return Err(Error::Insecure(
                "SMTP server sent unexpected data before the TLS handshake".into(),
            ));
        }
        Ok(self.stream.into_inner())
    }

    /// Reads one line; fails once `deadline` passes, however the data trickles in.
    async fn read_line(&mut self, deadline: Instant) -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let buf = timeout_at(deadline, self.stream.fill_buf())
                .await
                .map_err(|_| Error::Timeout("waiting for the SMTP server"))?
                .map_err(|e| Error::io("reading from the SMTP server", &e))?;
            if buf.is_empty() {
                return Err(Error::Io {
                    context: "reading from the SMTP server",
                    message: "connection closed by the server".into(),
                });
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&buf[..pos]);
                self.stream.consume(pos + 1);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            let n = buf.len();
            line.extend_from_slice(buf);
            self.stream.consume(n);
            if line.len() > MAX_LINE {
                return Err(Error::SmtpProtocol("reply line too long".into()));
            }
        }
    }

    /// Reads one (multi-line) reply, which must be complete within `limit`.
    async fn read_reply_within(&mut self, limit: Duration) -> Result<Reply> {
        let deadline = Instant::now() + limit;
        let mut code = None;
        let mut lines = Vec::new();
        loop {
            let line = self.read_line(deadline).await?;
            let malformed = || Error::SmtpProtocol("malformed reply".into());
            if line.len() < 3 || !line[..3].iter().all(u8::is_ascii_digit) {
                return Err(malformed());
            }
            let this: u16 = std::str::from_utf8(&line[..3])
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or_else(malformed)?;
            if !(200..600).contains(&this) || code.is_some_and(|c| c != this) {
                return Err(malformed());
            }
            code = Some(this);
            let (more, text) = match line.get(3) {
                None => (false, &[][..]),
                Some(b' ') => (false, &line[4..]),
                Some(b'-') => (true, &line[4..]),
                Some(_) => return Err(malformed()),
            };
            lines.push(String::from_utf8_lossy(text).into_owned());
            if !more {
                return Ok(Reply { code: this, lines });
            }
            if lines.len() >= MAX_LINES {
                return Err(Error::SmtpProtocol("reply has too many lines".into()));
            }
        }
    }

    async fn read_reply(&mut self) -> Result<Reply> {
        self.read_reply_within(self.timeout).await
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let stream = self.stream.get_mut();
        timeout(self.timeout, async {
            stream.write_all(bytes).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| Error::Timeout("sending to the SMTP server"))?
        .map_err(|e| Error::io("sending to the SMTP server", &e))
    }

    /// Sends one command line (CRLF is added) and reads the reply. `verb` is what
    /// gets traced; the line itself is never logged.
    async fn command(&mut self, verb: &str, line: &[u8]) -> Result<Reply> {
        tracing::trace!(command = verb, "SMTP command");
        let mut buf: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(line.len() + 2));
        buf.extend_from_slice(line);
        buf.extend_from_slice(b"\r\n");
        self.write(&buf).await?;
        self.read_reply().await
    }
}

/// Service extensions announced in the `EHLO` reply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Extensions {
    pub starttls: bool,
    /// Upper-case SASL mechanism names.
    pub auth: Vec<String>,
    /// `SIZE` limit in bytes; `Some(0)` means announced without a limit.
    pub size: Option<u64>,
    pub eight_bit_mime: bool,
    pub smtputf8: bool,
}

impl Extensions {
    fn parse(reply: &Reply) -> Self {
        let mut ext = Self::default();
        // The first line is the server's greeting name.
        for line in reply.lines.iter().skip(1) {
            let mut words = line.split_whitespace();
            let Some(keyword) = words.next().map(str::to_ascii_uppercase) else {
                continue;
            };
            match keyword.as_str() {
                "STARTTLS" => ext.starttls = true,
                "8BITMIME" => ext.eight_bit_mime = true,
                "SMTPUTF8" => ext.smtputf8 = true,
                "SIZE" => ext.size = Some(words.next().and_then(|n| n.parse().ok()).unwrap_or(0)),
                "AUTH" => ext.auth.extend(words.map(str::to_ascii_uppercase)),
                // Old servers: "AUTH=PLAIN LOGIN".
                k if k.starts_with("AUTH=") => {
                    ext.auth.push(k["AUTH=".len()..].to_owned());
                    ext.auth.extend(words.map(str::to_ascii_uppercase));
                }
                _ => {}
            }
        }
        ext.auth.sort();
        ext.auth.dedup();
        ext
    }
}

/// Recipients the server accepted and refused in one transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub accepted: Vec<String>,
    pub rejected: Vec<RejectedRecipient>,
}

/// Opens SMTP sessions. Holds the TLS configuration and the dialer that applies
/// the [`ConnectPolicy`](crate::ConnectPolicy).
#[derive(Debug)]
pub(crate) struct SmtpConnector {
    tls: TlsConfigCache,
    dialer: Dialer,
    timeout: Duration,
    /// How long to wait for the reply after the message data (RFC 5321 4.5.3.2.6
    /// suggests 10 minutes).
    data_timeout: Duration,
    /// Allows `TransportSecurity::None`. Exists only in test builds.
    #[cfg(test)]
    pub allow_plaintext: bool,
}

impl Default for SmtpConnector {
    fn default() -> Self {
        Self {
            tls: TlsConfigCache::default(),
            dialer: Dialer::default(),
            timeout: Duration::from_secs(60),
            data_timeout: Duration::from_secs(600),
            #[cfg(test)]
            allow_plaintext: false,
        }
    }
}

/// `EHLO` argument: a fixed address literal (RFC 5321 4.1.3) that identifies
/// neither the machine nor its network. Revealing the local address (often a
/// private one inside a server's network) would tell every mail server about the
/// deployment.
pub(crate) const EHLO_NAME: &str = "[127.0.0.1]";

impl SmtpConnector {
    /// Tests: the desktop policy (the fake servers listen on 127.0.0.1).
    #[cfg(test)]
    pub fn for_tests(tls: crate::tls::TlsSource, allow_plaintext: bool) -> Self {
        Self {
            tls: TlsConfigCache::new(tls),
            dialer: Dialer::new(crate::net::ConnectPolicy::desktop()),
            timeout: Duration::from_secs(10),
            data_timeout: Duration::from_secs(10),
            allow_plaintext,
        }
    }

    /// Replaces the dialer (the engine sets its policy).
    pub fn with_dialer(mut self, dialer: Dialer) -> Self {
        self.dialer = dialer;
        self
    }

    /// Replaces the TLS source (the `test-support` feature: trust a test root).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_tls(mut self, source: crate::tls::TlsSource) -> Self {
        self.tls = TlsConfigCache::new(source);
        self
    }

    /// TLS failures are told apart ([`Error::TlsSetup`]): Detect Settings.
    pub(crate) fn with_typed_tls_failures(mut self) -> Self {
        self.tls = self.tls.typed_copy();
        self
    }

    /// Checks the endpoint against the connect policy (port, and every address the
    /// host resolves to) without connecting.
    pub async fn vet(&self, endpoint: &ServerEndpoint) -> Result<()> {
        self.dialer
            .vet(endpoint.host.trim(), endpoint.port, self.timeout)
            .await
            .map(drop)
    }

    /// Whether this connector accepts the endpoint's transport security.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub fn check_transport(&self, endpoint: &ServerEndpoint) -> Result<()> {
        match endpoint.security {
            TransportSecurity::Tls | TransportSecurity::StartTls => Ok(()),
            TransportSecurity::None => {
                #[cfg(test)]
                if self.allow_plaintext {
                    return Ok(());
                }
                Err(Error::Insecure(
                    "unencrypted SMTP connections are not supported; use TLS or STARTTLS".into(),
                ))
            }
        }
    }

    /// Connects (under the connect policy), secures the connection and reads the
    /// extensions. Does not log in.
    pub async fn connect(&self, endpoint: &ServerEndpoint) -> Result<SmtpSession> {
        self.check_transport(endpoint)?;
        let host = endpoint.host.trim();
        let tcp = self
            .dialer
            .connect(host, endpoint.port, self.timeout)
            .await?;
        let name = EHLO_NAME;

        let (mut wire, secure): (Wire<Box<dyn Io>>, bool) = match endpoint.security {
            TransportSecurity::Tls => {
                let tls = self
                    .tls
                    .handshake(host, "smtp.host", tcp, self.timeout)
                    .await?;
                let mut wire = Wire::new(tls, self.timeout);
                read_greeting(&mut wire).await?;
                (wire, true)
            }
            TransportSecurity::StartTls => {
                let mut plain = Wire::new(tcp, self.timeout);
                read_greeting(&mut plain).await?;
                let ext = ehlo(&mut plain, name).await?;
                if !ext.starttls {
                    return Err(Error::Insecure(
                        "the SMTP server does not offer STARTTLS".into(),
                    ));
                }
                let reply = plain.command("STARTTLS", b"STARTTLS").await?;
                if reply.code != 220 {
                    return Err(Error::Insecure(format!(
                        "the SMTP server refused STARTTLS: {} {}",
                        reply.code,
                        reply.text()
                    )));
                }
                let tcp = plain.into_inner()?;
                let tls = self
                    .tls
                    .handshake(host, "smtp.host", tcp, self.timeout)
                    .await?;
                // Extensions from before STARTTLS are discarded (RFC 3207 4.2).
                (Wire::new(tls, self.timeout), true)
            }
            TransportSecurity::None => {
                let mut wire: Wire<Box<dyn Io>> = Wire::new(Box::new(tcp), self.timeout);
                read_greeting(&mut wire).await?;
                (wire, false)
            }
        };
        let ext = ehlo(&mut wire, name).await?;
        Ok(SmtpSession {
            wire,
            ext,
            secure,
            permit: None,
            data_timeout: self.data_timeout,
            #[cfg(test)]
            allow_plaintext: self.allow_plaintext,
        })
    }
}

async fn read_greeting<S: AsyncRead + AsyncWrite + Unpin>(wire: &mut Wire<S>) -> Result<()> {
    let reply = wire.read_reply().await?;
    match reply.code {
        220 => Ok(()),
        c if c >= 400 => Err(reply.rejected("the connection")),
        _ => Err(Error::SmtpProtocol("unexpected greeting".into())),
    }
}

async fn ehlo<S: AsyncRead + AsyncWrite + Unpin>(
    wire: &mut Wire<S>,
    name: &str,
) -> Result<Extensions> {
    let reply = wire
        .command("EHLO", format!("EHLO {name}").as_bytes())
        .await?;
    if reply.code != 250 {
        return Err(reply.rejected("EHLO"));
    }
    Ok(Extensions::parse(&reply))
}

/// An SMTP session after `EHLO` (over TLS in production).
pub(crate) struct SmtpSession {
    wire: Wire<Box<dyn Io>>,
    ext: Extensions,
    secure: bool,
    /// The connection's share of the engine's connection limits.
    #[allow(dead_code)] // held for its Drop
    permit: Option<ConnectionPermit>,
    data_timeout: Duration,
    #[cfg(test)]
    allow_plaintext: bool,
}

impl std::fmt::Debug for SmtpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSession")
            .field("ext", &self.ext)
            .field("secure", &self.secure)
            .finish_non_exhaustive()
    }
}

fn b64(data: &[u8]) -> Zeroizing<String> {
    Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(data))
}

/// The error for a failed `AUTH` reply. Only `535` (authentication credentials
/// invalid, RFC 4954) means a wrong user name or password. `454` (temporary
/// authentication failure), every other `4xx` and `534` (mechanism too weak) mean
/// the server could not check the password: not a rejection, so stored passwords
/// are kept. Other `5xx` replies are a refusal of the command.
fn auth_failed(reply: &Reply) -> Error {
    let text = reply.text();
    let text = if text.is_empty() {
        "rejected by the server".to_owned()
    } else {
        text
    };
    match reply.code {
        535 => Error::AuthenticationFailed(text),
        534 | 400..=499 => Error::AuthUnavailable(format!("{} {text}", reply.code)),
        _ => reply.rejected("AUTH"),
    }
}

/// Dot-stuffs CRLF message data (RFC 5321 4.5.2) and appends the end-of-data line.
/// Bare LF is turned into CRLF; a missing final line break is added.
pub(crate) fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 64 + 5);
    let mut line_start = true;
    let mut prev = 0u8;
    for &b in raw {
        if line_start && b == b'.' {
            out.push(b'.');
        }
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        line_start = b == b'\n';
        prev = b;
    }
    if !out.is_empty() && !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out
}

impl SmtpSession {
    /// Keeps `permit` (a share of the connection limits) until the session ends.
    pub fn hold(&mut self, permit: ConnectionPermit) {
        self.permit = Some(permit);
    }

    #[cfg(test)]
    pub fn extensions(&self) -> &Extensions {
        &self.ext
    }

    /// Plaintext authentication exists only for tests against local servers.
    #[cfg(test)]
    fn plaintext_allowed(&self) -> bool {
        self.allow_plaintext
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self)]
    fn plaintext_allowed(&self) -> bool {
        false
    }

    /// Authenticates with `AUTH PLAIN` (preferred) or `AUTH LOGIN`. Refuses to send
    /// credentials over an unencrypted connection.
    pub async fn authenticate(&mut self, user: &str, password: &Secret) -> Result<()> {
        if !self.secure && !self.plaintext_allowed() {
            return Err(Error::Insecure(
                "refusing to send credentials without TLS".into(),
            ));
        }
        let has = |m: &str| self.ext.auth.iter().any(|a| a == m);
        if has("PLAIN") {
            let pass = password.expose();
            let mut payload: Zeroizing<Vec<u8>> =
                Zeroizing::new(Vec::with_capacity(user.len() + pass.len() + 2));
            payload.push(0);
            payload.extend_from_slice(user.as_bytes());
            payload.push(0);
            payload.extend_from_slice(pass.as_bytes());
            let encoded = b64(&payload);
            let mut line: Zeroizing<Vec<u8>> =
                Zeroizing::new(Vec::with_capacity(encoded.len() + 12));
            line.extend_from_slice(b"AUTH PLAIN ");
            line.extend_from_slice(encoded.as_bytes());
            let reply = self.wire.command("AUTH", &line).await?;
            return self.finish_auth(&reply).await;
        }
        if has("LOGIN") {
            let reply = self.wire.command("AUTH", b"AUTH LOGIN").await?;
            if reply.code != 334 {
                return Err(auth_failed(&reply));
            }
            let reply = self
                .wire
                .command("AUTH", b64(user.as_bytes()).as_bytes())
                .await?;
            if reply.code != 334 {
                return self.finish_auth(&reply).await;
            }
            let reply = self
                .wire
                .command("AUTH", b64(password.expose().as_bytes()).as_bytes())
                .await?;
            return self.finish_auth(&reply).await;
        }
        // A server configuration problem, not a wrong password.
        Err(Error::AuthUnavailable(if self.ext.auth.is_empty() {
            "the SMTP server offers no authentication".into()
        } else {
            "the SMTP server offers no supported mechanism (PLAIN or LOGIN)".into()
        }))
    }

    async fn finish_auth(&mut self, reply: &Reply) -> Result<()> {
        match reply.code {
            235 => Ok(()),
            334 => {
                // An unexpected challenge: cancel the exchange.
                let _ = self.wire.command("AUTH", b"*").await;
                Err(Error::SmtpProtocol(
                    "unexpected authentication challenge".into(),
                ))
            }
            _ => Err(auth_failed(reply)),
        }
    }

    /// Runs one mail transaction. Returns which recipients were accepted and which
    /// refused; fails if all were refused or the message was not accepted.
    pub async fn send(&mut self, message: &Composed) -> Result<Delivery> {
        if message.smtputf8 && !self.ext.smtputf8 {
            return Err(Error::Unsupported(
                "the message has non-ASCII email addresses, but the server does not \
                 support SMTPUTF8"
                    .into(),
            ));
        }
        let size = u64::try_from(message.raw.len()).unwrap_or(u64::MAX);
        if let Some(limit) = self.ext.size.filter(|&l| l > 0) {
            if size > limit {
                return Err(Error::MessageTooLarge { size, limit });
            }
        }

        let mut mail = format!("MAIL FROM:<{}>", message.envelope_from);
        if self.ext.size.is_some() {
            let _ = write!(mail, " SIZE={size}");
        }
        if !message.raw.is_ascii() && self.ext.eight_bit_mime {
            mail.push_str(" BODY=8BITMIME");
        }
        if message.smtputf8 {
            mail.push_str(" SMTPUTF8");
        }
        let reply = self.wire.command("MAIL", mail.as_bytes()).await?;
        if !reply.positive() {
            return Err(reply.rejected("the sender (MAIL FROM)"));
        }

        let mut delivery = Delivery::default();
        for rcpt in &message.recipients {
            let reply = self
                .wire
                .command("RCPT", format!("RCPT TO:<{rcpt}>").as_bytes())
                .await?;
            if reply.positive() {
                delivery.accepted.push(rcpt.clone());
            } else if reply.code == 421 {
                return Err(reply.rejected("the recipient list (service closing)"));
            } else {
                delivery.rejected.push(RejectedRecipient {
                    address: rcpt.clone(),
                    code: reply.code,
                    reason: short_reason(&reply.lines.join(" ")),
                });
            }
        }
        if delivery.accepted.is_empty() {
            let _ = self.wire.command("RSET", b"RSET").await;
            return Err(Error::RecipientsRejected(delivery.rejected));
        }

        let reply = self.wire.command("DATA", b"DATA").await?;
        if reply.code != 354 {
            return Err(reply.rejected("the message (DATA)"));
        }
        tracing::trace!(bytes = size, "SMTP message data");
        // Until the end-of-data line is written, the server cannot accept the message.
        // Written in chunks so the timeout applies to progress, not to the whole
        // message (large attachments on slow links).
        for chunk in dot_stuff(&message.raw).chunks(64 * 1024) {
            self.wire.write(chunk).await?;
        }
        let outcome = async {
            self.wire.write(b".\r\n").await?;
            self.wire.read_reply_within(self.data_timeout).await
        }
        .await;
        let reply = outcome.map_err(|e| Error::SendOutcomeUnknown(e.to_string()))?;
        if !reply.positive() {
            return Err(reply.rejected("the message"));
        }
        Ok(delivery)
    }

    /// Ends the session politely. Errors are ignored.
    pub async fn quit(mut self) {
        let _ = self.wire.command("QUIT", b"QUIT").await;
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn dot_stuffing() {
        assert_eq!(dot_stuff(b".a\r\nb\r\n..c\r\n"), b"..a\r\nb\r\n...c\r\n");
        assert_eq!(dot_stuff(b"a\n.\nb"), b"a\r\n..\r\nb\r\n");
        assert_eq!(dot_stuff(b"x.y\r\n"), b"x.y\r\n");
    }

    #[tokio::test]
    async fn multi_line_replies_and_extensions() {
        let (client, mut server) = tokio::io::duplex(4096);
        server
            .write_all(
                b"250-mail.example.org Hello\r\n250-PIPELINING\r\n250-SIZE 1000\r\n\
                  250-auth plain LOGIN\r\n250-AUTH=XOAUTH2\r\n250-8BITMIME\r\n250 SMTPUTF8\r\n\
                  250 ok\r\n500 x\r\n251-a\r\n252 b\r\nxyz\r\n",
            )
            .await
            .unwrap();
        let mut wire = Wire::new(client, Duration::from_secs(5));
        let reply = wire.read_reply().await.unwrap();
        assert_eq!(reply.code, 250);
        let ext = Extensions::parse(&reply);
        assert_eq!(ext.size, Some(1000));
        assert_eq!(ext.auth, ["LOGIN", "PLAIN", "XOAUTH2"]);
        assert!(ext.eight_bit_mime && ext.smtputf8 && !ext.starttls);
        assert_eq!(wire.read_reply().await.unwrap().text(), "ok");
        assert_eq!(wire.read_reply().await.unwrap().code, 500);
        assert!(matches!(
            wire.read_reply().await,
            Err(Error::SmtpProtocol(_))
        ));
    }

    /// A server trickling a reply one byte at a time, each within the timeout, must
    /// still be cut off: the timeout covers the whole reply.
    #[tokio::test]
    async fn trickling_reply_times_out() {
        let (client, mut server) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let _ = server.write_all(b"250-").await;
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if server.write_all(b"a").await.is_err() {
                    break;
                }
            }
        });
        let mut wire = Wire::new(client, Duration::from_millis(1500));
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(10), wire.read_reply())
            .await
            .expect("the reply timeout did not end the read");
        assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn ehlo_name_is_a_fixed_address_literal() {
        assert_eq!(EHLO_NAME, "[127.0.0.1]");
    }

    /// Only 535 is a wrong password; temporary and server-side replies are not.
    #[test]
    fn only_535_is_a_rejected_password() {
        let reply = |code| Reply {
            code,
            lines: vec!["5.7.8 text".into()],
        };
        assert!(matches!(
            auth_failed(&reply(535)),
            Error::AuthenticationFailed(_)
        ));
        for code in [454, 421, 450, 534] {
            assert!(
                matches!(auth_failed(&reply(code)), Error::AuthUnavailable(_)),
                "{code}"
            );
        }
        assert!(matches!(
            auth_failed(&reply(504)),
            Error::SmtpRejected { code: 504, .. }
        ));
    }
}
