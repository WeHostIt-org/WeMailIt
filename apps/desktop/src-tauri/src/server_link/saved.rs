//! What a linked app keeps on disk between runs: `server-link.json` in the
//! data folder. **Never the device token** (that is only in the operating
//! system's secret store, [`crate::secrets::DeviceTokenStore`]) and never the
//! poll token of a request.
//!
//! The file is written to a temporary file next to it and renamed into place,
//! so a crash leaves the old or the new version, never half of one.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name in the data folder.
pub const LINK_FILE: &str = "server-link.json";

/// The version written.
pub const SAVED_VERSION: u8 = 1;

/// The server's defaults (`docs/desktop-link.md`), used until a server says
/// otherwise.
pub const DEFAULT_CHECK_IN_SECONDS: u64 = 300;
/// Lock after this long without reaching the server (7 days).
pub const DEFAULT_OFFLINE_LIMIT_SECONDS: u64 = 7 * 24 * 3600;
/// Show the countdown this long before the limit (3 days).
pub const DEFAULT_OFFLINE_WARNING_SECONDS: u64 = 3 * 24 * 3600;

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// [`SAVED_VERSION`].
    pub v: u8,
    /// The link, while linked.
    #[serde(default)]
    pub link: Option<SavedLink>,
    /// The last time a server unlinked this app (shown in Settings until it is
    /// linked again).
    #[serde(default)]
    pub unlinked: Option<UnlinkedNotice>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            v: SAVED_VERSION,
            link: None,
            unlinked: None,
        }
    }
}

/// A link to one server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLink {
    /// The server address, exactly as used (`https://host[:port]`).
    pub server: String,
    /// The device id the server gave (empty until known again after a
    /// recovery).
    pub device_id: String,
    /// Who the app is linked for, as the server last said.
    pub person: Option<Owner>,
    /// When it was linked (this computer's clock, Unix seconds).
    pub linked_at: i64,
    /// The server's time of the last check-in that reached it.
    pub last_check_in: Option<i64>,
    /// What the server last said.
    pub verdict: Verdict,
    /// The administrator address of the last `locked` answer.
    pub administrator_contact: Option<String>,
    /// Check in this often.
    pub check_in_seconds: u64,
    /// Lock after this long without reaching the server.
    pub offline_limit_seconds: u64,
    /// Count down this long before the limit.
    pub offline_warning_seconds: u64,
    /// How long the app has gone without reaching the server, as counted so
    /// far (see `super::offline`). Only grows, until a check-in reaches the
    /// server.
    pub offline_seconds: u64,
    /// The wall clock when `offline_seconds` was last counted.
    pub checkpoint_wall: i64,
}

/// What the server last said about this app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Verdict {
    /// Keep working.
    Active,
    /// Locked for `reason`.
    Locked {
        /// Why.
        reason: LockReason,
    },
    /// The server answered `401` to the device token (or the token is gone
    /// from the secret store): it no longer knows this app. Locked until the
    /// app is linked again to the same server.
    Forgotten,
}

/// Why the server locked the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockReason {
    /// An administrator locked it.
    Administrator,
    /// The person's WeMailIt sign-in is blocked.
    PersonBlocked,
    /// The person must sign in again in the app.
    SignInRequired,
}

/// A person, as the server names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    /// Name.
    pub name: String,
    /// Address.
    pub email: String,
}

/// The last unlink.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlinkedNotice {
    /// The server that unlinked the app.
    pub server: String,
    /// When the app learned it (this computer's clock).
    pub at: i64,
}

/// What [`load`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Loaded {
    /// No file.
    Missing,
    /// The file.
    Read(Box<Saved>),
    /// A file that cannot be read (damaged, or from a newer version).
    Unreadable,
}

/// Reads `path`.
pub fn load(path: &Path) -> Loaded {
    match std::fs::read(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Loaded::Missing,
        Err(_) => Loaded::Unreadable,
        Ok(bytes) => match serde_json::from_slice::<Saved>(&bytes) {
            Ok(saved) if saved.v == SAVED_VERSION => Loaded::Read(Box::new(saved)),
            _ => Loaded::Unreadable,
        },
    }
}

/// Writes `saved` to `path` (a temporary file, then a rename).
///
/// # Errors
///
/// The I/O error.
pub fn store(path: &Path, saved: &Saved) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(saved).map_err(std::io::Error::other)?;
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = std::path::PathBuf::from(temp);
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}
