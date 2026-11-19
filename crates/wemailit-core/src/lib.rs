//! # wemailit-core
//!
//! The WeMailIt mail engine. The same library is used in two places:
//!
//! - embedded in the Tauri desktop app (`apps/desktop/src-tauri`), and
//! - wrapped by the HTTP server (`crates/wemailit-server`) that backs the web client.
//!
//! What it does today:
//!
//! - keeps a local mail store on SQLite (accounts, folders with IMAP sync state,
//!   message metadata, conversations, cached bodies),
//! - synchronises it with IMAP servers over TLS or STARTTLS (CONDSTORE/QRESYNC when
//!   available, a full-flag fallback otherwise),
//! - groups messages into conversations,
//! - downloads and decodes message bodies on demand.
//!
//! Front-ends talk to the [`Engine`] handle. See [`protocols`] for what is planned.
//!
//! ## Modules
//!
//! - [`config`]: account connection settings (no credentials).
//! - [`model`]: the data types the engine returns.
//! - [`secret`]: [`Secret`] and the [`SecretStore`] trait for passwords.
//! - [`thread`]: threading rules.
//! - `store` (private): the SQLite store. All SQL lives there.
//! - `imap` (private): the IMAP client.
//! - `sync` (private): the folder sync algorithm.
//! - `mime` (private): MIME parsing with `mail-parser`.

pub mod config;
pub mod engine;
pub mod error;
mod imap;
mod mime;
pub mod model;
pub mod protocols;
pub mod secret;
mod store;
mod sync;
pub mod thread;

pub use config::{AccountConfig, ServerEndpoint, TransportSecurity};
pub use engine::{Engine, EngineInfo, EngineOptions, StoreLocation};
pub use error::{Error, Result};
pub use model::{
    Account, AccountId, AccountSyncReport, Attachment, Conversation, ConversationId,
    ConversationPage, ConversationSummary, EmailAddress, Folder, FolderId, FolderRole,
    FolderSyncReport, MessageBody, MessageFlags, MessageId, MessageSummary, Paging, SyncStrategy,
};
pub use secret::{MemorySecretStore, Secret, SecretKey, SecretStore};

pub(crate) use engine::Db;

#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod tests;

/// The engine's crate version, as recorded in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The product name shown to users.
pub const PRODUCT_NAME: &str = "WeMailIt";
