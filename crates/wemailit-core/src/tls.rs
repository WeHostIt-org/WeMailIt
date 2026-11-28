//! TLS client configuration (rustls with the `ring` provider), shared by the IMAP and
//! SMTP clients.
//!
//! Production connections always verify the server certificate with
//! `rustls-platform-verifier`, i.e. against the operating system's trust store
//! (Windows certificate store, or the system CA bundle on Linux), including the host
//! name. There is no switch to disable verification.
//!
//! Tests can build a configuration that trusts explicitly given root certificates
//! instead (`#[cfg(test)]`, or the `test-support` feature that only other crates'
//! dev-dependencies enable and that cannot be compiled into a release build).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::error::{Error, Result, TlsProblem};

/// Byte stream a mail protocol connection runs over (plain TCP or TLS).
pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Builds the production client configuration.
fn platform_config() -> Result<Arc<ClientConfig>> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .with_platform_verifier()
        .map_err(|e| Error::Tls(format!("loading the system trust store: {e}")))?
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Where the TLS configuration comes from.
#[derive(Clone, Default)]
pub(crate) enum TlsSource {
    /// The platform verifier, built on first use and then reused.
    #[default]
    Platform,
    /// A fixed configuration (tests, and the `test-support` feature only).
    #[cfg(any(test, feature = "test-support"))]
    Fixed(Arc<ClientConfig>),
    /// A trust store that cannot be loaded (unit tests only).
    #[cfg(test)]
    Unavailable,
}

impl std::fmt::Debug for TlsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Platform => f.write_str("Platform"),
            #[cfg(any(test, feature = "test-support"))]
            Self::Fixed(_) => f.write_str("Fixed"),
            #[cfg(test)]
            Self::Unavailable => f.write_str("Unavailable"),
        }
    }
}

/// Caches the client configuration.
#[derive(Debug, Default)]
pub(crate) struct TlsConfigCache {
    source: TlsSource,
    cached: Mutex<Option<Arc<ClientConfig>>>,
    /// Failures are reported as [`Error::TlsSetup`] with the reason told
    /// apart (Detect Settings), instead of [`Error::Tls`].
    pub(crate) typed: bool,
}

impl TlsConfigCache {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(source: TlsSource) -> Self {
        Self {
            source,
            cached: Mutex::new(None),
            typed: false,
        }
    }

    /// A cache of the same source whose failures are typed
    /// ([`TlsConfigCache::typed`]).
    pub(crate) fn typed_copy(&self) -> Self {
        Self {
            source: self.source.clone(),
            cached: Mutex::new(None),
            typed: true,
        }
    }

    pub fn config(&self) -> Result<Arc<ClientConfig>> {
        let config = match &self.source {
            TlsSource::Platform => (|| {
                let mut cached = self
                    .cached
                    .lock()
                    .map_err(|_| Error::Internal("TLS configuration lock poisoned".into()))?;
                if let Some(config) = cached.as_ref() {
                    return Ok(config.clone());
                }
                let config = platform_config()?;
                *cached = Some(config.clone());
                Ok(config)
            })(),
            #[cfg(any(test, feature = "test-support"))]
            TlsSource::Fixed(config) => Ok(config.clone()),
            #[cfg(test)]
            TlsSource::Unavailable => Err(Error::Tls(
                "loading the system trust store: none in this test".into(),
            )),
        };
        match config {
            Err(Error::Tls(message)) if self.typed => Err(Error::TlsSetup {
                problem: TlsProblem::TrustStore,
                message,
            }),
            other => other,
        }
    }

    /// Runs the TLS handshake over `tcp`, verifying the certificate for `host`.
    /// `host_field` names the configuration field for an invalid host name.
    pub async fn handshake(
        &self,
        host: &str,
        host_field: &'static str,
        tcp: TcpStream,
        limit: Duration,
    ) -> Result<Box<dyn Io>> {
        let config = self.config()?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|_| Error::invalid_config(host_field, "not a valid DNS name or IP address"))?;
        let stream = timeout(limit, TlsConnector::from(config).connect(name, tcp))
            .await
            .map_err(|_| Error::Timeout("negotiating TLS"))?
            .map_err(|e| {
                if self.typed {
                    typed_failure(&e)
                } else {
                    Error::Tls(e.to_string())
                }
            })?;
        Ok(Box::new(stream))
    }
}

/// A failed TLS handshake with its reason told apart ([`Error::TlsSetup`]):
/// a certificate that could not be verified; a server that answered without
/// TLS (its bytes are no TLS record); the connection broken off, or no TLS
/// version or cipher in common.
pub(crate) fn typed_failure(e: &std::io::Error) -> Error {
    let inner = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let problem = match inner {
        Some(
            rustls::Error::InvalidMessage(_)
            | rustls::Error::InappropriateMessage { .. }
            | rustls::Error::InappropriateHandshakeMessage { .. },
        ) => TlsProblem::NotTls,
        Some(
            rustls::Error::InvalidCertificate(_)
            | rustls::Error::NoCertificatesPresented
            | rustls::Error::InvalidCertRevocationList(_),
        ) => TlsProblem::Certificate,
        None if e.kind() == std::io::ErrorKind::InvalidData => TlsProblem::NotTls,
        _ => TlsProblem::Failed,
    };
    Error::TlsSetup {
        problem,
        message: e.to_string(),
    }
}

/// A configuration that trusts only the given roots (tests, and the
/// `test-support` feature only). It still verifies the certificate and host name.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn config_with_roots(
    roots: Vec<rustls::pki_types::CertificateDer<'static>>,
) -> Result<Arc<ClientConfig>> {
    let mut store = rustls::RootCertStore::empty();
    for root in roots {
        store.add(root).map_err(|e| Error::Tls(e.to_string()))?;
    }
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .with_root_certificates(store)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Fills `buf` from the crypto provider's secure random generator.
pub(crate) fn random_bytes(buf: &mut [u8]) -> Result<()> {
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(buf)
        .map_err(|_| Error::Internal("the system random number generator failed".into()))
}
