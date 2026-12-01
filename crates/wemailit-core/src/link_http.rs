//! The HTTPS client a linked desktop app uses to talk to its WeMailIt server
//! (`docs/desktop-link.md`): JSON over HTTP/1.1, one request per connection.
//!
//! - **The server address** ([`parse_server_address`]) is only an origin:
//!   `https://host[:port]`, without a user name, password, path, query or
//!   fragment. A typed address without a scheme gets `https://`. `http://` is
//!   refused, except for this computer (`localhost`, `127.0.0.0/8`, `[::1]`)
//!   when the caller allows it ([`LinkHttp::allow_plain_loopback`]: the
//!   desktop app does in debug builds only, for tests and development).
//! - **TLS** is always verified against the operating system's trust store,
//!   with the host name (the engine's own TLS configuration, [`crate::tls`]).
//!   There is no switch to turn it off.
//! - **Where it connects**: the host name is resolved once, every address is
//!   vetted with the [`ConnectPolicy`] the caller gives (the desktop app's
//!   preset: anything but unspecified, multicast and broadcast addresses), and
//!   the client connects to a vetted address, never to the name again.
//! - **Bounded**: the connection, the TLS handshake and the whole request each
//!   have a time limit; an answer's head and body are capped
//!   ([`MAX_ANSWER_BYTES`]). Redirects are not followed (the caller sees the
//!   status). No cookies, no proxy, no compression.
//! - **Secrets**: the bearer token is marked sensitive in the request and is
//!   never logged; nothing about the request or the answer is logged here.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::Instant;
use url::{Host, Url};
use zeroize::Zeroizing;

use crate::net::ConnectPolicy;
use crate::secret::Secret;
use crate::tls::TlsConfigCache;

/// The largest answer read, head and body each, in bytes.
pub const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// The largest number of header fields in an answer.
const MAX_HEADERS: usize = 64;

/// Why a typed server address cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressProblem {
    /// Nothing was typed.
    Empty,
    /// It is not a web address.
    NotAnAddress,
    /// It is not `https` (or `http` for this computer where allowed).
    NotHttps,
    /// It carries a user name or password.
    Credentials,
    /// It has a path, a query or a fragment: only the server is asked for.
    NotOnlyTheServer,
}

impl AddressProblem {
    /// A message that can be shown as it is.
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Enter the server address your administrator gave you.",
            Self::NotAnAddress => "This is not a server address. For example webmail.example.com.",
            Self::NotHttps => "Only https addresses can be used.",
            Self::Credentials => "Enter the address without a user name or password.",
            Self::NotOnlyTheServer => {
                "Enter only the server address, without anything after the name."
            }
        }
    }
}

/// Whether `url`'s host is this computer: `localhost`, a `*.localhost` name, or
/// a loopback address.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Reads a typed server address as the origin it will be used as
/// (`https://host[:port]`, no trailing slash). `plain_loopback`: `http://` is
/// allowed for this computer ([`is_loopback`]).
///
/// # Errors
///
/// The [`AddressProblem`].
pub fn parse_server_address(typed: &str, plain_loopback: bool) -> Result<Url, AddressProblem> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(AddressProblem::Empty);
    }
    if typed.chars().any(|c| c.is_whitespace() || c.is_control()) || typed.len() > 512 {
        return Err(AddressProblem::NotAnAddress);
    }
    let with_scheme = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| AddressProblem::NotAnAddress)?;
    match url.scheme() {
        "https" => {}
        "http" if plain_loopback && is_loopback(&url) => {}
        "http" => return Err(AddressProblem::NotHttps),
        _ => return Err(AddressProblem::NotAnAddress),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AddressProblem::Credentials);
    }
    let host_ok = match url.host() {
        Some(Host::Domain(name)) => {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                && !name.starts_with('.')
                && !name.contains("..")
        }
        Some(Host::Ipv4(ip)) => !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast(),
        Some(Host::Ipv6(ip)) => !ip.is_unspecified() && !ip.is_multicast(),
        None => false,
    };
    if !host_ok {
        return Err(AddressProblem::NotAnAddress);
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(AddressProblem::NotOnlyTheServer);
    }
    // The origin only, as it will be shown and used.
    let origin = url.origin().ascii_serialization();
    Url::parse(&origin).map_err(|_| AddressProblem::NotAnAddress)
}

/// What went wrong on the way (never what the server said).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkHttpError {
    /// The address is not one this client may use (see the module docs).
    Address,
    /// The host could not be resolved or reached, or the connect policy refused
    /// every address.
    Unreachable,
    /// The TLS handshake or the certificate check failed.
    Tls,
    /// No answer in time.
    Timeout,
    /// The answer is larger than [`MAX_ANSWER_BYTES`].
    TooLarge,
    /// The connection broke or the answer was not HTTP.
    Broken,
}

impl std::fmt::Display for LinkHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Address => "the server address cannot be used",
            Self::Unreachable => "the server could not be reached",
            Self::Tls => "the server's certificate could not be verified",
            Self::Timeout => "the server did not answer in time",
            Self::TooLarge => "the server's answer was too large",
            Self::Broken => "the connection to the server broke",
        })
    }
}

impl std::error::Error for LinkHttpError {}

/// An answer: the status, `Retry-After` in seconds when given, and the body.
///
/// The body may hold a token (the device token of a `linked` answer): it is
/// wiped when dropped, and `Debug` shows only its length.
pub struct LinkAnswer {
    /// The HTTP status.
    pub status: u16,
    /// `Retry-After`, as whole seconds (an HTTP date is not read).
    pub retry_after: Option<u64>,
    /// The body (at most [`MAX_ANSWER_BYTES`]).
    pub body: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for LinkAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkAnswer")
            .field("status", &self.status)
            .field("retry_after", &self.retry_after)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// The time limits of one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTimes {
    /// Resolving and connecting.
    pub connect: Duration,
    /// Everything, from the first lookup to the last byte of the answer.
    pub request: Duration,
}

impl Default for LinkTimes {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            request: Duration::from_secs(30),
        }
    }
}

/// The client (see the module docs). Cheap to clone.
#[derive(Debug, Clone)]
pub struct LinkHttp {
    tls: Arc<TlsConfigCache>,
    policy: ConnectPolicy,
    plain_loopback: bool,
    times: LinkTimes,
}

impl Default for LinkHttp {
    fn default() -> Self {
        Self::new(ConnectPolicy::desktop())
    }
}

impl LinkHttp {
    /// A client that vets addresses with `policy` and verifies certificates
    /// against the platform trust store; `https` only.
    pub fn new(policy: ConnectPolicy) -> Self {
        Self {
            tls: Arc::new(TlsConfigCache::default()),
            policy,
            plain_loopback: false,
            times: LinkTimes::default(),
        }
    }

    /// Also allows `http://` to this computer ([`is_loopback`]).
    #[must_use]
    pub fn allow_plain_loopback(mut self) -> Self {
        self.plain_loopback = true;
        self
    }

    /// Whether `http://` to this computer is allowed.
    pub fn plain_loopback_allowed(&self) -> bool {
        self.plain_loopback
    }

    /// Other time limits.
    #[must_use]
    pub fn with_times(mut self, times: LinkTimes) -> Self {
        self.times = times;
        self
    }

    /// Sends `POST <server><path>` with the JSON `body` and, when given,
    /// `Authorization: Bearer <bearer>`, and returns the answer whatever its
    /// status.
    ///
    /// # Errors
    ///
    /// [`LinkHttpError`]: nothing usable came back.
    pub async fn post_json(
        &self,
        server: &Url,
        path: &str,
        bearer: Option<&Secret>,
        body: &[u8],
    ) -> Result<LinkAnswer, LinkHttpError> {
        let deadline = Instant::now() + self.times.request;
        let check = parse_server_address(server.as_str(), self.plain_loopback)
            .map_err(|_| LinkHttpError::Address)?;
        if check.as_str() != server.as_str() && format!("{}/", check.as_str()) != server.as_str() {
            return Err(LinkHttpError::Address);
        }
        if !path.starts_with('/') || path.contains(['?', '#', ' ']) || path.contains("..") {
            return Err(LinkHttpError::Address);
        }
        let tls = server.scheme() == "https";
        let host = match server.host() {
            Some(Host::Domain(name)) => name.to_owned(),
            Some(Host::Ipv4(ip)) => ip.to_string(),
            Some(Host::Ipv6(ip)) => ip.to_string(),
            None => return Err(LinkHttpError::Address),
        };
        let port = server
            .port_or_known_default()
            .ok_or(LinkHttpError::Address)?;
        let host_header = match (server.host_str(), server.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            (None, _) => return Err(LinkHttpError::Address),
        };

        let connect_by = (Instant::now() + self.times.connect).min(deadline);
        let tcp = tokio::time::timeout_at(connect_by, self.connect(&host, port))
            .await
            .map_err(|_| LinkHttpError::Timeout)??;
        let io: Box<dyn crate::tls::Io> = if tls {
            let limit = connect_by.saturating_duration_since(Instant::now());
            self.tls
                .handshake(&host, "server", tcp, limit)
                .await
                .map_err(|e| match e {
                    crate::Error::Timeout(_) => LinkHttpError::Timeout,
                    _ => LinkHttpError::Tls,
                })?
        } else {
            Box::new(tcp)
        };
        let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(MAX_ANSWER_BYTES.max(8 * 1024))
            .max_headers(MAX_HEADERS)
            .handshake::<_, Full<Bytes>>(TokioIo::new(io))
            .await
            .map_err(|_| LinkHttpError::Broken)?;
        let driver = tokio::spawn(async move {
            let _ = conn.await;
        });
        let result = tokio::time::timeout_at(deadline, async {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(header::HOST, host_header)
                .header(header::USER_AGENT, "WeMailIt")
                .header(header::ACCEPT, "application/json")
                .header(header::ACCEPT_ENCODING, "identity")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONNECTION, "close");
            if let Some(token) = bearer {
                let value = Zeroizing::new(format!("Bearer {}", token.expose()));
                let mut value =
                    HeaderValue::from_str(&value).map_err(|_| LinkHttpError::Address)?;
                value.set_sensitive(true);
                request = request.header(header::AUTHORIZATION, value);
            }
            let request = request
                .body(Full::new(Bytes::copy_from_slice(body)))
                .map_err(|_| LinkHttpError::Address)?;
            let response = sender
                .send_request(request)
                .await
                .map_err(|_| LinkHttpError::Broken)?;
            read_answer(response).await
        })
        .await
        .map_err(|_| LinkHttpError::Timeout);
        driver.abort();
        result?
    }
}

/// The status, `Retry-After` and the body (at most [`MAX_ANSWER_BYTES`]).
async fn read_answer(
    response: hyper::Response<hyper::body::Incoming>,
) -> Result<LinkAnswer, LinkHttpError> {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let declared = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > u64::try_from(MAX_ANSWER_BYTES).unwrap_or(u64::MAX)) {
        return Err(LinkHttpError::TooLarge);
    }
    let mut stream = response.into_body();
    // Room for the largest answer at once: a buffer that grew would leave
    // copies of a token behind that are never wiped.
    let mut data = Zeroizing::new(Vec::with_capacity(MAX_ANSWER_BYTES));
    while let Some(frame) = stream.frame().await {
        let frame = frame.map_err(|_| LinkHttpError::Broken)?;
        if let Some(chunk) = frame.data_ref() {
            if data.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
                return Err(LinkHttpError::TooLarge);
            }
            data.extend_from_slice(chunk);
        }
    }
    Ok(LinkAnswer {
        status,
        retry_after,
        body: data,
    })
}

impl LinkHttp {
    /// Resolves `host` once, vets every address, then connects to the first
    /// vetted one that answers.
    async fn connect(&self, host: &str, port: u16) -> Result<TcpStream, LinkHttpError> {
        let addresses: Vec<IpAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
            vec![ip]
        } else {
            tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| LinkHttpError::Unreachable)?
                .map(|a| a.ip())
                .collect()
        };
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|ip| self.policy.check_connect(host, port, *ip).is_err())
        {
            return Err(LinkHttpError::Unreachable);
        }
        for ip in addresses {
            if let Ok(tcp) = TcpStream::connect((ip, port)).await {
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
        }
        Err(LinkHttpError::Unreachable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_origins_over_https() {
        let ok = |typed: &str| parse_server_address(typed, false).map(|u| u.to_string());
        assert_eq!(
            ok("webmail.example.com").unwrap(),
            "https://webmail.example.com/"
        );
        assert_eq!(
            ok(" https://WebMail.Example.com/ ").unwrap(),
            "https://webmail.example.com/"
        );
        assert_eq!(
            ok("https://webmail.example.com:8443").unwrap(),
            "https://webmail.example.com:8443/"
        );
        assert_eq!(
            ok("https://webmail.example.com:443").unwrap(),
            "https://webmail.example.com/"
        );
        assert_eq!(ok("10.0.0.5").unwrap(), "https://10.0.0.5/");
        assert_eq!(ok("[fd00::5]").unwrap(), "https://[fd00::5]/");
    }

    #[test]
    fn odd_addresses_are_refused() {
        let bad = |typed: &str| parse_server_address(typed, false).unwrap_err();
        assert_eq!(bad(""), AddressProblem::Empty);
        assert_eq!(bad("   "), AddressProblem::Empty);
        assert_eq!(bad("http://webmail.example.com"), AddressProblem::NotHttps);
        assert_eq!(bad("http://localhost:8080"), AddressProblem::NotHttps);
        assert_eq!(
            bad("https://user:pw@webmail.example.com"),
            AddressProblem::Credentials
        );
        assert_eq!(
            bad("https://user@webmail.example.com"),
            AddressProblem::Credentials
        );
        for odd in [
            "ftp://webmail.example.com",
            "file:///C:/x",
            "javascript:alert(1)",
            "https://",
            "https://web mail.example.com",
            "https://0.0.0.0",
            "https://224.0.0.1",
            "https://exa_mple.com",
            // Inside the address (the URL parser would drop it silently).
            "webmail.exa\nmple.com",
            "webmail.exa\tmple.com",
        ] {
            let problem = parse_server_address(odd, true).unwrap_err();
            assert!(
                matches!(
                    problem,
                    AddressProblem::NotAnAddress | AddressProblem::NotHttps
                ),
                "{odd:?}: {problem:?}"
            );
        }
        for extra in [
            "https://webmail.example.com/wemailit",
            "https://webmail.example.com/?a=1",
            "https://webmail.example.com/#x",
        ] {
            assert_eq!(bad(extra), AddressProblem::NotOnlyTheServer, "{extra}");
        }
    }

    #[test]
    fn plain_http_only_for_this_computer_and_only_when_allowed() {
        for local in [
            "http://localhost:8080",
            "http://127.0.0.1:3000",
            "http://[::1]:3000",
        ] {
            assert!(parse_server_address(local, true).is_ok(), "{local}");
            assert_eq!(
                parse_server_address(local, false).unwrap_err(),
                AddressProblem::NotHttps
            );
        }
        assert_eq!(
            parse_server_address("http://10.0.0.5", true).unwrap_err(),
            AddressProblem::NotHttps
        );
    }

    #[tokio::test]
    async fn a_client_refuses_http_unless_allowed() {
        let client = LinkHttp::default();
        let url = Url::parse("http://127.0.0.1:9/").unwrap();
        assert!(matches!(
            client.post_json(&url, "/api/v1/x", None, b"{}").await,
            Err(LinkHttpError::Address)
        ));
        let url = Url::parse("https://example.com/path").unwrap();
        assert!(matches!(
            client.post_json(&url, "/api/v1/x", None, b"{}").await,
            Err(LinkHttpError::Address)
        ));
    }
}
