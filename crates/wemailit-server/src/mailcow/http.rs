//! The HTTPS transport to Mailcow's API (`https://<address>/api/v1/...`).
//!
//! Built like the single sign-on client (`oidc/http.rs`), with what the Mailcow
//! API needs on top:
//!
//! 1. the address is an `https://` origin without user name, password, path,
//!    query or fragment, set by an administrator ([`Address::parse`]); request
//!    paths are fixed templates built by [`super::client`], never taken from a
//!    request;
//! 2. the host is resolved **once** and **every** address is vetted with the
//!    mail engine's `server` connect policy: public unicast addresses only, except
//!    that the Mailcow host may be on a private network when the administrator
//!    stated so for the Mail Server with the same host; cloud metadata never;
//! 3. the connection goes to a vetted address and the peer is checked to be that
//!    address (no DNS rebinding);
//! 4. TLS with rustls against the platform trust store (no switch to weaken it;
//!    only test builds can trust a test certificate, through the engine's
//!    `test-support` hooks);
//! 5. redirects are never followed (any `3xx` is [`TransportError::Redirect`]);
//!    the answer is read up to a per-call size limit; one request finishes
//!    within [`REQUEST_TIMEOUT`] and waits at most [`PERMIT_WAIT`] for one of
//!    [`MAX_CONCURRENT`] server-wide slots;
//! 6. the API key travels only in the `X-API-Key` header; no cookie is ever kept
//!    or sent (Mailcow makes a PHP session for a key; it is dropped with the
//!    connection).
//!
//! Errors never carry response bodies, the key or request bodies.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::{header, Method, Request};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;
use wemailit_core::ConnectPolicy;
use zeroize::Zeroizing;

/// Time limit of one request: resolving, connecting, TLS, sending, reading.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Requests to Mailcow running at once, server-wide.
pub const MAX_CONCURRENT: usize = 4;
/// How long a request waits for a free slot.
pub const PERMIT_WAIT: Duration = Duration::from_secs(5);
/// Most resolved addresses tried.
const MAX_ADDRESSES: usize = 8;

/// The Mailcow address: an `https://` origin.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    host: String,
    port: u16,
}

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.origin())
    }
}

/// Why an address was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressProblem {
    /// Empty.
    Missing,
    /// Not a URL, or not one of a host.
    Invalid,
    /// Not `https://`.
    NotHttps,
    /// A user name or password in the URL.
    Credentials,
    /// A path other than `/` (or `/api/v1/`), a query or a fragment.
    Extra,
    /// A host name a resolver would read as a number (`127.1`, `0x7f`).
    Numeric,
}

impl AddressProblem {
    /// The field error code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "required",
            Self::Invalid | Self::Numeric => "invalid",
            Self::NotHttps => "https_required",
            Self::Credentials => "credentials_not_allowed",
            Self::Extra => "origin_only",
        }
    }

    /// The message shown under the field.
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "Enter Mailcow's address.",
            Self::Invalid => "Enter an address like mail.example.com.",
            Self::NotHttps => "Mailcow is reached over HTTPS only.",
            Self::Credentials => "Leave the user name and password out of the address.",
            Self::Extra => "Enter only the address, without a path or anything after it.",
            Self::Numeric => "Enter a host name or an IP address written the usual way.",
        }
    }
}

impl Address {
    /// Reads what an administrator typed: `mail.example.com`, `mail.example.com:8443`
    /// or `https://mail.example.com[/]` (also with `/api/v1/`). A missing scheme
    /// means `https://`; any other scheme is refused, as are credentials, other
    /// paths, queries and fragments.
    ///
    /// # Errors
    ///
    /// The [`AddressProblem`].
    pub fn parse(typed: &str) -> Result<Self, AddressProblem> {
        let t = typed.trim();
        if t.is_empty() {
            return Err(AddressProblem::Missing);
        }
        if t.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(AddressProblem::Invalid);
        }
        let with_scheme = if t.contains("://") {
            t.to_owned()
        } else {
            format!("https://{t}")
        };
        let url = Url::parse(&with_scheme).map_err(|_| AddressProblem::Invalid)?;
        if url.scheme() != "https" {
            return Err(AddressProblem::NotHttps);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(AddressProblem::Credentials);
        }
        let path = url.path().trim_end_matches('/');
        if !(path.is_empty() || path == "/api/v1")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(AddressProblem::Extra);
        }
        let host = match url.host() {
            Some(url::Host::Domain(d)) => {
                let d = d.trim_end_matches('.').to_ascii_lowercase();
                if looks_numeric(&d) {
                    return Err(AddressProblem::Numeric);
                }
                d
            }
            Some(url::Host::Ipv4(a)) => a.to_string(),
            Some(url::Host::Ipv6(a)) => a.to_string(),
            None => return Err(AddressProblem::Invalid),
        };
        if host.is_empty() {
            return Err(AddressProblem::Invalid);
        }
        let port = url.port_or_known_default().ok_or(AddressProblem::Invalid)?;
        Ok(Self { host, port })
    }

    /// The host (lowercase name or IP address without brackets).
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// `https://host[:port]`, as stored and shown.
    pub fn origin(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 443 {
            format!("https://{host}")
        } else {
            format!("https://{host}:{}", self.port)
        }
    }
}

/// A name every label of which is digits (or hex with `0x`): resolvers may read
/// it as an IPv4 address (`127.1`, `2130706433`). The same rule as the server's
/// host settings.
fn looks_numeric(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or_default();
    !last.is_empty()
        && (last.chars().all(|c| c.is_ascii_digit())
            || (last.len() > 2
                && last[..2].eq_ignore_ascii_case("0x")
                && last[2..].chars().all(|c| c.is_ascii_hexdigit())))
}

/// Whether private addresses may be contacted for the Mailcow host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    /// The administrator stated the host is on a private network.
    pub private_network: bool,
}

/// Why a request failed. Shown only in the server log and as a class to the
/// browser; never a response body, never the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The connect policy refused the port or an address.
    AddressRefused(String),
    /// Name resolution, connection, TLS or the HTTP handshake failed: the request
    /// was not sent.
    Network(String),
    /// The connection broke after the request was handed over: Mailcow may
    /// have acted on it.
    Lost(String),
    /// The certificate could not be verified.
    Certificate,
    /// Took longer than [`REQUEST_TIMEOUT`].
    Timeout,
    /// A `3xx` answer: redirects are never followed.
    Redirect(u16),
    /// The answer was larger than the call allows.
    TooLarge,
    /// Every slot was busy for [`PERMIT_WAIT`].
    Busy,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AddressRefused(why) => write!(f, "address refused by the connect policy: {why}"),
            Self::Network(why) => write!(f, "network error: {why}"),
            Self::Lost(why) => write!(f, "connection lost after sending: {why}"),
            Self::Certificate => f.write_str("the certificate could not be verified"),
            Self::Timeout => f.write_str("timed out"),
            Self::Redirect(s) => write!(f, "answered with a redirect (HTTP {s}), not followed"),
            Self::TooLarge => f.write_str("answer too large"),
            Self::Busy => f.write_str("too many requests to Mailcow at once"),
        }
    }
}

/// One answer: status and body (read up to the call's limit).
pub struct Answer {
    /// HTTP status.
    pub status: u16,
    /// The body. May hold mail text (quarantine): never logged.
    pub body: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answer")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// One of the transport's connection slots, held while a request runs.
#[derive(Debug)]
pub struct Slot<'a>(#[allow(dead_code)] tokio::sync::SemaphorePermit<'a>);

/// The HTTPS transport. Cheap to share.
pub struct Transport {
    tls_override: Option<Arc<ClientConfig>>,
    platform: Mutex<Option<Arc<ClientConfig>>>,
    permits: tokio::sync::Semaphore,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("mailcow::Transport")
            .field("tls_override", &self.tls_override.is_some())
            .finish_non_exhaustive()
    }
}

impl Transport {
    /// A transport that verifies certificates against the platform trust store,
    /// or, only in test builds (the engine's `test-support` hooks, which cannot be
    /// compiled into a release build), against the given configuration.
    pub fn new(tls_override: Option<Arc<ClientConfig>>) -> Self {
        Self {
            tls_override,
            platform: Mutex::new(None),
            permits: tokio::sync::Semaphore::new(MAX_CONCURRENT),
        }
    }

    fn tls(&self) -> Result<Arc<ClientConfig>, TransportError> {
        if let Some(c) = &self.tls_override {
            return Ok(c.clone());
        }
        let mut cached = self
            .platform
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = cached.as_ref() {
            return Ok(c.clone());
        }
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|e| TransportError::Network(e.to_string()))?
                .with_platform_verifier()
                .map_err(|e| {
                    TransportError::Network(format!("loading the system trust store: {e}"))
                })?
                .with_no_client_auth();
        let config = Arc::new(config);
        *cached = Some(config.clone());
        Ok(config)
    }

    /// Waits (at most [`PERMIT_WAIT`]) for one of the [`MAX_CONCURRENT`]
    /// connection slots. The caller checks what may have changed while it
    /// waited, then sends with it.
    ///
    /// # Errors
    ///
    /// [`TransportError::Busy`].
    pub async fn slot(&self) -> Result<Slot<'_>, TransportError> {
        let permit = tokio::time::timeout(PERMIT_WAIT, self.permits.acquire())
            .await
            .map_err(|_| TransportError::Busy)?
            .map_err(|_| TransportError::Busy)?;
        Ok(Slot(permit))
    }

    /// Sends one request in a slot taken with [`Self::slot`]. `path` is a fixed
    /// template from [`super::client`] (already percent-encoded), `body` JSON
    /// for a `POST`.
    ///
    /// # Errors
    ///
    /// See [`TransportError`]. Every status other than `3xx` is an [`Answer`].
    #[allow(clippy::too_many_arguments)] // one request's parts, all needed, none optional
    pub async fn send(
        &self,
        _slot: &Slot<'_>,
        address: &Address,
        reach: Reach,
        key: &str,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        max_bytes: usize,
    ) -> Result<Answer, TransportError> {
        tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.send_inner(address, reach, key, method, path, body, max_bytes),
        )
        .await
        .map_err(|_| TransportError::Timeout)?
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_inner(
        &self,
        address: &Address,
        reach: Reach,
        key: &str,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        max_bytes: usize,
    ) -> Result<Answer, TransportError> {
        let (host, port) = (address.host(), address.port());
        let mut policy = ConnectPolicy::server()
            .allow_port(port)
            .map_err(|e| TransportError::AddressRefused(e.to_string()))?;
        if reach.private_network {
            policy = policy
                .allow_endpoint(host, port, true)
                .map_err(|e| TransportError::AddressRefused(e.to_string()))?;
        }
        let addrs = resolve(host, port).await?;
        for a in &addrs {
            policy
                .check_connect(host, port, a.ip())
                .map_err(|e| TransportError::AddressRefused(e.to_string()))?;
        }
        let tcp = connect(&addrs).await?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|_| TransportError::Network("bad server name".into()))?;
        let tls = TlsConnector::from(self.tls()?)
            .connect(name, tcp)
            .await
            .map_err(|e| {
                if is_certificate_error(&e) {
                    TransportError::Certificate
                } else {
                    TransportError::Network(format!("TLS: {e}"))
                }
            })?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|e| TransportError::Network(format!("HTTP: {e}")))?;
        // Ends with this call on every path, including an error, an early
        // return, or the caller's timeout dropping this future.
        let _driver = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));

        let authority = address.origin().trim_start_matches("https://").to_owned();
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, authority)
            .header(header::USER_AGENT, "WeMailIt")
            .header(header::ACCEPT, "application/json")
            .header(header::CONNECTION, "close")
            .header("X-API-Key", key);
        let request = match body {
            None => builder
                .body(Full::new(Bytes::new()))
                .map_err(|_| TransportError::Network("bad request".into()))?,
            Some(b) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                builder
                    .body(Full::new(Bytes::from(b)))
                    .map_err(|_| TransportError::Network("bad request".into()))?
            }
        };
        let res = sender
            .send_request(request)
            .await
            .map_err(|e| TransportError::Lost(format!("HTTP: {e}")))?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(TransportError::Redirect(status));
        }
        if let Some(len) = res
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok())
        {
            if len > max_bytes {
                return Err(TransportError::TooLarge);
            }
        }
        let collected = Limited::new(res.into_body(), max_bytes)
            .collect()
            .await
            .map_err(|e| {
                if e.downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some()
                {
                    TransportError::TooLarge
                } else {
                    TransportError::Lost(format!("reading the answer: {e}"))
                }
            })?;
        Ok(Answer {
            status,
            body: Zeroizing::new(collected.to_bytes().to_vec()),
        })
    }
}

fn is_certificate_error(e: &std::io::Error) -> bool {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|r| {
            matches!(
                r,
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented
            )
        })
}

/// Aborts the connection task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, TransportError> {
    let mut addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| TransportError::Network(format!("resolving {host}: {e}")))?
            .collect()
    };
    let mut seen = std::collections::BTreeSet::new();
    addrs.retain(|a| seen.insert(*a));
    if addrs.is_empty() {
        return Err(TransportError::Network(format!("{host} has no addresses")));
    }
    Ok(addrs)
}

/// Connects to the first vetted address that answers, and checks the peer is
/// exactly that address.
async fn connect(addrs: &[SocketAddr]) -> Result<TcpStream, TransportError> {
    let mut last = None;
    for addr in addrs.iter().take(MAX_ADDRESSES) {
        match TcpStream::connect(addr).await {
            Ok(tcp) => {
                if tcp.peer_addr().ok() != Some(*addr) {
                    return Err(TransportError::AddressRefused(
                        "connected peer differs from the vetted address".into(),
                    ));
                }
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(e) => last = Some(e.to_string()),
        }
    }
    Err(TransportError::Network(
        last.unwrap_or_else(|| "no address answered".into()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let ok = |s: &str| Address::parse(s).map(|a| a.origin());
        assert_eq!(
            ok("mail.example.com"),
            Ok("https://mail.example.com".into())
        );
        assert_eq!(
            ok(" Mail.Example.COM. "),
            Ok("https://mail.example.com".into())
        );
        assert_eq!(
            ok("https://mail.example.com/"),
            Ok("https://mail.example.com".into())
        );
        assert_eq!(
            ok("https://mail.example.com/api/v1/"),
            Ok("https://mail.example.com".into())
        );
        assert_eq!(
            ok("mail.example.com:8443"),
            Ok("https://mail.example.com:8443".into())
        );
        assert_eq!(ok("[::1]:8443"), Ok("https://[::1]:8443".into()));
        assert_eq!(ok("https://10.0.0.5"), Ok("https://10.0.0.5".into()));
        assert_eq!(ok(""), Err(AddressProblem::Missing));
        assert_eq!(ok("http://mail.example.com"), Err(AddressProblem::NotHttps));
        assert_eq!(ok("ftp://mail.example.com"), Err(AddressProblem::NotHttps));
        assert_eq!(
            ok("https://admin:pw@mail.example.com"),
            Err(AddressProblem::Credentials)
        );
        assert_eq!(
            ok("https://user@mail.example.com"),
            Err(AddressProblem::Credentials)
        );
        assert_eq!(
            ok("https://mail.example.com/admin"),
            Err(AddressProblem::Extra)
        );
        assert_eq!(
            ok("https://mail.example.com/?x=1"),
            Err(AddressProblem::Extra)
        );
        assert_eq!(
            ok("https://mail.example.com/#x"),
            Err(AddressProblem::Extra)
        );
        assert_eq!(ok("mail example.com"), Err(AddressProblem::Invalid));
        // `url` canonicalises these to IPv4 literals already, and refuses a
        // name whose last label is a number; `looks_numeric` backs that up.
        assert!(ok("127.1").is_ok_and(|o| o == "https://127.0.0.1"));
        assert_eq!(ok("host.0x7f"), Err(AddressProblem::Invalid));
        assert_eq!(ok("host.123"), Err(AddressProblem::Invalid));
        assert!(looks_numeric("host.0x7f") && looks_numeric("host.123"));
        assert!(!looks_numeric("mail.example.com") && !looks_numeric("host.0xg"));
    }

    #[test]
    fn private_addresses_only_when_stated() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let p = ConnectPolicy::server().allow_port(443).unwrap();
        assert!(p
            .check_connect("mail.example.com", 443, ip("10.0.0.5"))
            .is_err());
        assert!(p
            .check_connect("mail.example.com", 443, ip("169.254.169.254"))
            .is_err());
        let p = p.allow_endpoint("mail.example.com", 443, true).unwrap();
        assert!(p
            .check_connect("mail.example.com", 443, ip("10.0.0.5"))
            .is_ok());
        assert!(p
            .check_connect("mail.example.com", 443, ip("169.254.169.254"))
            .is_err());
    }
}
