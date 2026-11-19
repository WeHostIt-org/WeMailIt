//! TLS client configuration (rustls with the `ring` provider).
//!
//! Production connections always verify the server certificate with
//! `rustls-platform-verifier`, i.e. against the operating system's trust store
//! (Windows certificate store, or the system CA bundle on Linux), including the host
//! name. There is no switch to disable verification.
//!
//! Tests can build a configuration that trusts explicitly given root certificates
//! instead (`#[cfg(test)]` only).

use std::sync::{Arc, Mutex};

use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;

use crate::error::{Error, Result};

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
    /// A fixed configuration (tests only).
    #[cfg(test)]
    Fixed(Arc<ClientConfig>),
}

impl std::fmt::Debug for TlsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Platform => f.write_str("Platform"),
            #[cfg(test)]
            Self::Fixed(_) => f.write_str("Fixed"),
        }
    }
}

/// Caches the client configuration.
#[derive(Debug, Default)]
pub(crate) struct TlsConfigCache {
    source: TlsSource,
    cached: Mutex<Option<Arc<ClientConfig>>>,
}

impl TlsConfigCache {
    #[cfg(test)]
    pub fn new(source: TlsSource) -> Self {
        Self {
            source,
            cached: Mutex::new(None),
        }
    }

    pub fn config(&self) -> Result<Arc<ClientConfig>> {
        match &self.source {
            TlsSource::Platform => {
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
            }
            #[cfg(test)]
            TlsSource::Fixed(config) => Ok(config.clone()),
        }
    }
}

/// A configuration that trusts only the given roots (tests only).
#[cfg(test)]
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
