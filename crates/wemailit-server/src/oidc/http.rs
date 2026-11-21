//! The outbound HTTPS client of single sign-on: discovery documents, signing keys
//! and the token endpoint.
//!
//! Every request:
//!
//! 1. must be `https://` without user name or password in the URL;
//! 2. resolves the host name **once** and vets **every** address with the mail
//!    engine's `server` connect policy ([`ConnectPolicy::check_connect`]): public
//!    unicast addresses only, except that the issuer's own host and port may be on
//!    a private network when the administrator said so for that provider
//!    (`privateNetwork`); cloud metadata addresses never. One refused address
//!    refuses the host;
//! 3. connects to a vetted address itself and checks that the peer is exactly that
//!    address, so a second DNS answer cannot change the target (no DNS rebinding);
//! 4. negotiates TLS with rustls, verifying the certificate and host name against
//!    the platform trust store (the same configuration as the mail engine; there
//!    is no switch to weaken it);
//! 5. never follows redirects (any `3xx` is a failure), accepts only `200`, and
//!    reads at most [`MAX_RESPONSE_BYTES`];
//! 6. finishes within [`REQUEST_TIMEOUT`] altogether, and waits at most
//!    [`PERMIT_WAIT`] for one of [`MAX_CONCURRENT`] server-wide slots.
//!
//! Errors never contain response bodies, tokens or secrets.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::{header, Method, Request, StatusCode};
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
/// Largest response body read.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// Requests to identity providers running at once, server-wide.
pub const MAX_CONCURRENT: usize = 8;
/// How long a request waits for a free slot.
pub const PERMIT_WAIT: Duration = Duration::from_secs(5);
/// Most resolved addresses tried.
const MAX_ADDRESSES: usize = 8;

/// Why a request failed. Shown only in the server log and as an audit reason
/// class; never to the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Not an `https://` URL, or a malformed one.
    BadUrl,
    /// The connect policy refused the port or an address.
    AddressRefused(String),
    /// Name resolution, connection, TLS or HTTP failed.
    Network(String),
    /// Took longer than [`REQUEST_TIMEOUT`].
    Timeout,
    /// The answer was not `200` (redirects are not followed).
    Status(u16),
    /// The answer was larger than [`MAX_RESPONSE_BYTES`].
    TooLarge,
    /// Every slot was busy for [`PERMIT_WAIT`].
    Busy,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadUrl => f.write_str("not an https URL"),
            Self::AddressRefused(why) => write!(f, "address refused by the connect policy: {why}"),
            Self::Network(why) => write!(f, "network error: {why}"),
            Self::Timeout => f.write_str("timed out"),
            Self::Status(s) => write!(f, "answered HTTP {s}"),
            Self::TooLarge => f.write_str("answer too large"),
            Self::Busy => f.write_str("too many requests to identity providers at once"),
        }
    }
}

/// Where a provider's issuer lives, and whether its host may be private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trust {
    /// The issuer's host (lowercase name or IP address, without brackets).
    pub issuer_host: String,
    /// The issuer's port.
    pub issuer_port: u16,
    /// The administrator stated the issuer host is on a private network.
    pub private_network: bool,
}

impl Trust {
    /// The trust for an issuer URL.
    ///
    /// # Errors
    ///
    /// [`FetchError::BadUrl`] for anything but an `https://` URL with a host.
    pub fn for_issuer(issuer: &str, private_network: bool) -> Result<Self, FetchError> {
        let url = Url::parse(issuer).map_err(|_| FetchError::BadUrl)?;
        let (host, port) = host_port(&url)?;
        Ok(Self {
            issuer_host: host,
            issuer_port: port,
            private_network,
        })
    }

    /// The connect policy for a request to `host`:`port`: the `server` preset with
    /// that port allowed (public addresses only), plus, for exactly the issuer's
    /// host and port of a provider on a private network, private addresses.
    fn policy(&self, host: &str, port: u16) -> Result<ConnectPolicy, FetchError> {
        let mut policy = ConnectPolicy::server()
            .allow_port(port)
            .map_err(|e| FetchError::AddressRefused(e.to_string()))?;
        if self.private_network && host == self.issuer_host && port == self.issuer_port {
            policy = policy
                .allow_endpoint(host, port, true)
                .map_err(|e| FetchError::AddressRefused(e.to_string()))?;
        }
        Ok(policy)
    }
}

/// The host (lowercase name or IP address without brackets) and port of an
/// `https://` URL without credentials.
///
/// # Errors
///
/// [`FetchError::BadUrl`] otherwise.
pub fn host_port(url: &Url) -> Result<(String, u16), FetchError> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::BadUrl);
    }
    let host = match url.host() {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_ascii_lowercase(),
        Some(url::Host::Ipv4(a)) => a.to_string(),
        Some(url::Host::Ipv6(a)) => a.to_string(),
        None => return Err(FetchError::BadUrl),
    };
    if host.is_empty() {
        return Err(FetchError::BadUrl);
    }
    let port = url.port_or_known_default().ok_or(FetchError::BadUrl)?;
    Ok((host, port))
}

/// A form `POST` (the token endpoint).
pub struct FormPost {
    /// `application/x-www-form-urlencoded` body. Contains the code and verifier.
    pub body: Zeroizing<String>,
    /// `Authorization` header (client secret, HTTP Basic), if used.
    pub authorization: Option<Zeroizing<String>>,
}

/// The HTTPS client. Cheap to share.
pub struct Client {
    tls_override: Option<Arc<ClientConfig>>,
    platform: Mutex<Option<Arc<ClientConfig>>>,
    permits: tokio::sync::Semaphore,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("oidc::Client")
            .field("tls_override", &self.tls_override.is_some())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client that verifies certificates against the platform trust store, or,
    /// only in test builds (the mail engine's `test-support` hooks, which cannot be
    /// compiled into a release build), against the given configuration.
    pub fn new(tls_override: Option<Arc<ClientConfig>>) -> Self {
        Self {
            tls_override,
            platform: Mutex::new(None),
            permits: tokio::sync::Semaphore::new(MAX_CONCURRENT),
        }
    }

    fn tls(&self) -> Result<Arc<ClientConfig>, FetchError> {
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
                .map_err(|e| FetchError::Network(e.to_string()))?
                .with_platform_verifier()
                .map_err(|e| FetchError::Network(format!("loading the system trust store: {e}")))?
                .with_no_client_auth();
        let config = Arc::new(config);
        *cached = Some(config.clone());
        Ok(config)
    }

    /// `GET url` and returns the body of a `200` answer.
    ///
    /// # Errors
    ///
    /// See [`FetchError`].
    pub async fn get(&self, trust: &Trust, url: &Url) -> Result<Zeroizing<Vec<u8>>, FetchError> {
        self.request(trust, url, None).await
    }

    /// `POST url` with a form body and returns the body of a `200` answer.
    ///
    /// # Errors
    ///
    /// See [`FetchError`].
    pub async fn post_form(
        &self,
        trust: &Trust,
        url: &Url,
        form: FormPost,
    ) -> Result<Zeroizing<Vec<u8>>, FetchError> {
        self.request(trust, url, Some(form)).await
    }

    async fn request(
        &self,
        trust: &Trust,
        url: &Url,
        form: Option<FormPost>,
    ) -> Result<Zeroizing<Vec<u8>>, FetchError> {
        let _permit = tokio::time::timeout(PERMIT_WAIT, self.permits.acquire())
            .await
            .map_err(|_| FetchError::Busy)?
            .map_err(|_| FetchError::Busy)?;
        tokio::time::timeout(REQUEST_TIMEOUT, self.request_inner(trust, url, form))
            .await
            .map_err(|_| FetchError::Timeout)?
    }

    async fn request_inner(
        &self,
        trust: &Trust,
        url: &Url,
        form: Option<FormPost>,
    ) -> Result<Zeroizing<Vec<u8>>, FetchError> {
        let (host, port) = host_port(url)?;
        let policy = trust.policy(&host, port)?;
        let addrs = resolve(&host, port).await?;
        for a in &addrs {
            policy
                .check_connect(&host, port, a.ip())
                .map_err(|e| FetchError::AddressRefused(e.to_string()))?;
        }
        let tcp = connect(&addrs).await?;

        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| FetchError::BadUrl)?;
        let tls = TlsConnector::from(self.tls()?)
            .connect(name, tcp)
            .await
            .map_err(|e| FetchError::Network(format!("TLS: {e}")))?;

        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|e| FetchError::Network(format!("HTTP: {e}")))?;
        // Ends with this call on every path, including an error, an early
        // return, or the caller's timeout dropping this future.
        let _driver = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));

        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let authority = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_owned(),
        };
        let builder = Request::builder()
            .uri(path)
            .header(header::HOST, authority)
            .header(header::USER_AGENT, "WeMailIt")
            .header(header::ACCEPT, "application/json")
            .header(header::CONNECTION, "close");
        let request = match form {
            None => builder
                .method(Method::GET)
                .body(Full::new(Bytes::new()))
                .map_err(|_| FetchError::BadUrl)?,
            Some(form) => {
                let mut b = builder
                    .method(Method::POST)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
                if let Some(auth) = &form.authorization {
                    b = b.header(header::AUTHORIZATION, auth.as_str());
                }
                b.body(Full::new(Bytes::from(form.body.as_bytes().to_vec())))
                    .map_err(|_| FetchError::BadUrl)?
            }
        };
        let res = sender
            .send_request(request)
            .await
            .map_err(|e| FetchError::Network(format!("HTTP: {e}")))?;
        let status = res.status();
        if status != StatusCode::OK {
            return Err(FetchError::Status(status.as_u16()));
        }
        if let Some(len) = res
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok())
        {
            if len > MAX_RESPONSE_BYTES {
                return Err(FetchError::TooLarge);
            }
        }
        let collected = Limited::new(res.into_body(), MAX_RESPONSE_BYTES)
            .collect()
            .await
            .map_err(|e| {
                if e.downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some()
                {
                    FetchError::TooLarge
                } else {
                    FetchError::Network(format!("reading the answer: {e}"))
                }
            })?;
        Ok(Zeroizing::new(collected.to_bytes().to_vec()))
    }
}

/// Aborts the connection task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, FetchError> {
    let mut addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| FetchError::Network(format!("resolving {host}: {e}")))?
            .collect()
    };
    let mut seen = std::collections::BTreeSet::new();
    addrs.retain(|a| seen.insert(*a));
    if addrs.is_empty() {
        return Err(FetchError::Network(format!("{host} has no addresses")));
    }
    Ok(addrs)
}

/// Connects to the first vetted address that answers, and checks the peer is
/// exactly that address.
async fn connect(addrs: &[SocketAddr]) -> Result<TcpStream, FetchError> {
    let mut last = None;
    for addr in addrs.iter().take(MAX_ADDRESSES) {
        match TcpStream::connect(addr).await {
            Ok(tcp) => {
                if tcp.peer_addr().ok() != Some(*addr) {
                    return Err(FetchError::AddressRefused(
                        "connected peer differs from the vetted address".into(),
                    ));
                }
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(e) => last = Some(e.to_string()),
        }
    }
    Err(FetchError::Network(
        last.unwrap_or_else(|| "no address answered".into()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = |s: &str| host_port(&Url::parse(s).unwrap());
        assert_eq!(
            u("https://Sso.Example.com/x"),
            Ok(("sso.example.com".into(), 443))
        );
        assert_eq!(u("https://[::1]:8443/"), Ok(("::1".into(), 8443)));
        assert_eq!(u("http://sso.example.com/"), Err(FetchError::BadUrl));
        assert_eq!(u("https://a:b@sso.example.com/"), Err(FetchError::BadUrl));
    }

    #[test]
    fn private_addresses_only_for_the_issuer_host_and_port() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let public = Trust::for_issuer("https://sso.example.com", false).unwrap();
        let p = public.policy("sso.example.com", 443).unwrap();
        assert!(p
            .check_connect("sso.example.com", 443, ip("10.0.0.5"))
            .is_err());
        assert!(p
            .check_connect("sso.example.com", 443, ip("127.0.0.1"))
            .is_err());
        assert!(p
            .check_connect("sso.example.com", 443, ip("169.254.169.254"))
            .is_err());
        assert!(p
            .check_connect("sso.example.com", 443, ip("93.184.216.34"))
            .is_ok());

        let private = Trust::for_issuer("https://sso.internal:8443/realms/x", true).unwrap();
        let p = private.policy("sso.internal", 8443).unwrap();
        assert!(p
            .check_connect("sso.internal", 8443, ip("10.0.0.5"))
            .is_ok());
        assert!(p
            .check_connect("sso.internal", 8443, ip("169.254.169.254"))
            .is_err());
        // Another host or port named by the discovery document: public only.
        let p = private.policy("keys.internal", 8443).unwrap();
        assert!(p
            .check_connect("keys.internal", 8443, ip("10.0.0.6"))
            .is_err());
        let p = private.policy("sso.internal", 443).unwrap();
        assert!(p
            .check_connect("sso.internal", 443, ip("10.0.0.5"))
            .is_err());

        // An issuer given as a metadata address is refused even on a private
        // network: the literal names exactly that address, but never that one.
        for issuer in ["https://169.254.169.254/", "https://[fd00:ec2::254]:8443/"] {
            let t = Trust::for_issuer(issuer, true).unwrap();
            let (host, port) = (t.issuer_host.clone(), t.issuer_port);
            let p = t.policy(&host, port).unwrap();
            assert!(
                p.check_connect(&host, port, host.parse().unwrap()).is_err(),
                "{issuer}"
            );
        }
        // A literal private issuer on a private network still works.
        let t = Trust::for_issuer("https://10.0.0.7:8443/", true).unwrap();
        let p = t.policy("10.0.0.7", 8443).unwrap();
        assert!(p.check_connect("10.0.0.7", 8443, ip("10.0.0.7")).is_ok());
    }

    /// A provider that takes the request and then never answers: once the
    /// caller gives up, the connection must be closed, not left to a task that
    /// keeps it open.
    #[tokio::test]
    async fn a_request_given_up_on_closes_its_connection() {
        // Stalled before the answer, and stalled halfway through its body.
        given_up_closes(false).await;
        given_up_closes(true).await;
    }

    async fn given_up_closes(start_answering: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = certified.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()),
        );
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tls.read(&mut buf).await;
            if start_answering {
                tls.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{")
                    .await
                    .unwrap();
                tls.flush().await.unwrap();
            }
            // Answer no more, and wait for the client to go.
            loop {
                match tls.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = closed_tx.send(());
        });

        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let client_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = Client::new(Some(Arc::new(client_config)));
        let issuer = format!("https://127.0.0.1:{port}/");
        let trust = Trust::for_issuer(&issuer, true).unwrap();
        let url = Url::parse(&format!("{issuer}.well-known/openid-configuration")).unwrap();
        let gave_up = tokio::time::timeout(
            Duration::from_millis(500),
            client.request_inner(&trust, &url, None),
        )
        .await;
        assert!(gave_up.is_err(), "the stalled provider answered");
        tokio::time::timeout(Duration::from_secs(5), closed_rx)
            .await
            .expect("the connection stayed open after the request was given up")
            .unwrap();
    }
}
