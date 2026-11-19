//! Server configuration, read from environment variables.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `WEMAILIT_BIND` | `127.0.0.1:8080` | Address and port to listen on |
//! | `WEMAILIT_WEB_DIR` | `web/dist` | Directory containing the built web client |
//! | `WEMAILIT_DATA_DIR` | `data` | Directory for the server database and generated key |
//! | `WEMAILIT_SECRET_KEY` | unset | Master key, base64 of 32 bytes (see [`crate::crypto`]) |
//! | `WEMAILIT_SECRET_KEY_FILE` | unset | File containing the master key |
//! | `WEMAILIT_SECRET_KEY_PREVIOUS` | unset | Older keys, decrypt only (rotation) |
//! | `WEMAILIT_SECRET_KEY_PREVIOUS_FILE` | unset | File with older keys, one per line |
//! | `WEMAILIT_PUBLIC_URL` | unset | Public origin, e.g. `https://webmail.example.com` |
//! | `WEMAILIT_TRUSTED_PROXIES` | unset | Reverse proxy IPs/CIDRs whose `X-Forwarded-For` is believed |
//! | `WEMAILIT_INSECURE_DEV_COOKIES` | `false` | Local development over plain HTTP only: drop `Secure` and HSTS |
//! | `WEMAILIT_LOG` | `info` | Log filter (`tracing` `EnvFilter` syntax) |
//! | `WEMAILIT_LOG_FORMAT` | `text` | `text` or `json` |
//!
//! The key variables are read by [`crate::crypto::Keyring::load`], not here, so the
//! key never sits in [`Config`].

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{bail, Context, Result};

use crate::net::TrustedProxies;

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
}

fn parse_bool(name: &str, value: Option<&str>) -> Result<bool> {
    match value.map(str::trim) {
        None | Some("" | "0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(other) => bail!("{name} must be true or false, got {other:?}"),
    }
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
        Ok(Self {
            bind,
            web_dir,
            data_dir,
            public_origin,
            trusted_proxies,
            secure_cookies,
            log_filter,
            log_format,
        })
    }
}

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
    }
}
