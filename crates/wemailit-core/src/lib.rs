//! # wemailit-core
//!
//! The WeMailIt mail engine. The same library is used in two places:
//!
//! - embedded in the Tauri desktop app (`apps/desktop/src-tauri`), and
//! - wrapped by the HTTP server (`crates/wemailit-server`) that backs the web client.
//!
//! At this stage the crate contains the account configuration model, the error type and
//! the [`Engine`] handle. Protocol support (IMAP, SMTP, `ManageSieve`, `CalDAV`/`CardDAV`
//! via `SOGo`, Mailcow autoconfig) is planned and described in [`protocols`], but not
//! implemented yet.

pub mod config;
pub mod engine;
pub mod error;
pub mod protocols;

pub use config::{AccountConfig, ServerEndpoint, TransportSecurity};
pub use engine::{Engine, EngineInfo};
pub use error::{Error, Result};

/// The engine's crate version, as recorded in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The product name shown to users.
pub const PRODUCT_NAME: &str = "WeMailIt";
