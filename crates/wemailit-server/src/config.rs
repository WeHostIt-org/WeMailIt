//! Server configuration, read from environment variables.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `WEMAILIT_BIND` | `127.0.0.1:8080` | Address and port to listen on |
//! | `WEMAILIT_WEB_DIR` | `web/dist` | Directory containing the built web client |
//! | `WEMAILIT_LOG` | `info` | Log filter (`tracing` `EnvFilter` syntax) |
//! | `WEMAILIT_LOG_FORMAT` | `text` | `text` or `json` |

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{bail, Context, Result};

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
    /// Log filter directive.
    pub log_filter: String,
    /// Log output format.
    pub log_format: LogFormat,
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
        let log_filter = lookup("WEMAILIT_LOG").unwrap_or_else(|| "info".to_owned());
        let log_format = match lookup("WEMAILIT_LOG_FORMAT").as_deref() {
            None | Some("text") => LogFormat::Text,
            Some("json") => LogFormat::Json,
            Some(other) => bail!("WEMAILIT_LOG_FORMAT must be 'text' or 'json', got {other:?}"),
        };
        Ok(Self {
            bind,
            web_dir,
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
        assert_eq!(cfg.log_format, LogFormat::Text);
    }

    #[test]
    fn overrides_and_errors() {
        let cfg = Config::from_lookup(|k| match k {
            "WEMAILIT_BIND" => Some("0.0.0.0:9000".into()),
            "WEMAILIT_LOG_FORMAT" => Some("json".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(cfg.bind.port(), 9000);
        assert_eq!(cfg.log_format, LogFormat::Json);

        assert!(Config::from_lookup(|k| (k == "WEMAILIT_BIND").then(|| "nope".into())).is_err());
        assert!(
            Config::from_lookup(|k| (k == "WEMAILIT_LOG_FORMAT").then(|| "xml".into())).is_err()
        );
    }
}
