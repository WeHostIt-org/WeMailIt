//! What a linked app keeps on disk between runs: `server-link.json` in the
//! data folder. **Never the device token** (that is only in the operating
//! system's secret store, [`crate::secrets::DeviceTokenStore`]) and never the
//! poll token of a request.
//!
//! - **Sealed.** The file carries a keyed check (`mac`, HMAC-SHA256) whose key
//!   is in the secret store next to the token ([`crate::secrets::LinkSeal`]).
//!   A file whose check fails is not believed: see `super::LinkHost::open`.
//! - **Guarded.** The seal entry also keeps the lock state ([`SealState`]: a
//!   [`Guard`] while linked, the server that unlinked the app, an epoch). At
//!   start the guard is the anchor and the stricter of the file and the guard
//!   wins ([`Guard::merge_into`]); a sealed file of an older epoch is not
//!   believed. So an older sealed copy of the file put back cannot lower the
//!   offline count, raise the limit or lift a lock.
//! - **Bounded.** Every value read back is held to the same bounds as a value
//!   from the server ([`SavedLink::bounded`]).
//! - **Atomic.** The file is written to a temporary file of its own (a unique
//!   name) next to it and renamed into place, so a crash leaves the old or the
//!   new version, never half of one. The host writes it from one place at a
//!   time, newest state last.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ring::hmac;
use serde::{Deserialize, Serialize};
use wemailit_core::Secret;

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

/// The bounds of the server's times, whether they come from the server or
/// from the file.
pub const CHECK_IN_BOUNDS: (u64, u64) = (60, 3600);
/// One hour to 90 days.
pub const OFFLINE_LIMIT_BOUNDS: (u64, u64) = (3600, 90 * 24 * 3600);

/// Longest texts kept from a server (characters).
pub const MAX_DEVICE_ID: usize = 128;
/// A person's name.
pub const MAX_NAME: usize = 200;
/// An address.
pub const MAX_ADDRESS: usize = 320;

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
    /// linked again). Also tells the next start that a device token still in
    /// the secret store for this server is a leftover to remove.
    #[serde(default)]
    pub unlinked: Option<UnlinkedNotice>,
    /// Goes up on every link and unlink, here and in the seal entry
    /// ([`SealState::epoch`]): a sealed file of an earlier epoch is an older
    /// copy and is not believed.
    #[serde(default)]
    pub epoch: u64,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            v: SAVED_VERSION,
            link: None,
            unlinked: None,
            epoch: 0,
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
    /// Locked until a check-in reaches the server: the link was recovered
    /// from the secret store, the file's check failed, or the secret store
    /// could not be read.
    #[serde(default)]
    pub check_needed: bool,
    /// The device token is gone (from the secret store, or the server no
    /// longer knows it) while the last verdict was an administrator's or a
    /// blocked person's lock: that lock stays, and Link Again is not offered.
    #[serde(default)]
    pub link_lost: bool,
}

impl SavedLink {
    /// A link known only from its server (a token without its file, or the
    /// guard): locked until a check-in reaches the server.
    pub fn recovered(server: &str, now_wall: i64) -> Self {
        Self {
            server: server.to_owned(),
            device_id: String::new(),
            person: None,
            linked_at: now_wall,
            last_check_in: None,
            verdict: Verdict::Active,
            administrator_contact: None,
            check_in_seconds: DEFAULT_CHECK_IN_SECONDS,
            offline_limit_seconds: DEFAULT_OFFLINE_LIMIT_SECONDS,
            offline_warning_seconds: DEFAULT_OFFLINE_WARNING_SECONDS,
            offline_seconds: 0,
            checkpoint_wall: now_wall,
            check_needed: true,
            link_lost: false,
        }
    }

    /// The same bounds as for a server's answer, and clean texts.
    #[must_use]
    pub fn bounded(mut self) -> Self {
        self.check_in_seconds = self
            .check_in_seconds
            .clamp(CHECK_IN_BOUNDS.0, CHECK_IN_BOUNDS.1);
        self.offline_limit_seconds = self
            .offline_limit_seconds
            .clamp(OFFLINE_LIMIT_BOUNDS.0, OFFLINE_LIMIT_BOUNDS.1);
        self.offline_warning_seconds = self.offline_warning_seconds.min(self.offline_limit_seconds);
        self.checkpoint_wall = self.checkpoint_wall.max(0);
        self.device_id = clean_text(&self.device_id, MAX_DEVICE_ID);
        self.person = self.person.map(Owner::bounded);
        self.administrator_contact = self
            .administrator_contact
            .map(|c| clean_text(&c, MAX_ADDRESS))
            .filter(|c| !c.is_empty());
        self
    }
}

/// `text` without control characters, trimmed, at most `max` characters.
pub fn clean_text(text: &str, max: usize) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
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
    /// The server answered `401 unauthenticated` to the device token (or the
    /// token is gone from the secret store while the last verdict allowed
    /// it): it no longer knows this app. Locked until the app is linked again
    /// to the same server.
    Forgotten,
}

impl Verdict {
    /// How strict: an administrator's or a blocked person's lock above the
    /// others, any lock above none.
    fn rank(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Locked {
                reason: LockReason::SignInRequired,
            }
            | Self::Forgotten => 1,
            Self::Locked { .. } => 2,
        }
    }

    /// An administrator's or a blocked person's lock: only the server lifts it.
    pub fn held_by_server(self) -> bool {
        matches!(
            self,
            Self::Locked {
                reason: LockReason::Administrator | LockReason::PersonBlocked
            }
        )
    }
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

impl Owner {
    /// Clean texts of sensible length.
    #[must_use]
    pub fn bounded(self) -> Self {
        Self {
            name: clean_text(&self.name, MAX_NAME),
            email: clean_text(&self.email, MAX_ADDRESS),
        }
    }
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

/// The copy of the lock state kept in the secret store (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Guard {
    /// The server.
    pub server: String,
    /// The last verdict.
    pub verdict: Verdict,
    /// The offline count when it was written.
    pub offline_seconds: u64,
    /// The offline limit.
    pub offline_limit_seconds: u64,
    /// The link was lost under a server's lock.
    #[serde(default)]
    pub link_lost: bool,
}

/// The offline count is copied into the guard when it grew this much since
/// the last copy (or crossed the warning or the limit), not at every count.
pub const GUARD_STEP_SECONDS: u64 = 600;

impl Guard {
    /// The guard of `link`.
    pub fn of(link: &SavedLink) -> Self {
        Self {
            server: link.server.clone(),
            verdict: link.verdict,
            offline_seconds: link.offline_seconds,
            offline_limit_seconds: link.offline_limit_seconds,
            link_lost: link.link_lost,
        }
    }

    /// Whether `self` (the state now) must be written over `stored`.
    pub fn worth_writing(&self, stored: Option<&Self>, warning: u64) -> bool {
        let Some(stored) = stored else {
            return true;
        };
        let crossed = |at: u64| stored.offline_seconds < at && self.offline_seconds >= at;
        self.server != stored.server
            || self.verdict != stored.verdict
            || self.link_lost != stored.link_lost
            || self.offline_limit_seconds != stored.offline_limit_seconds
            || self.offline_seconds < stored.offline_seconds
            || self.offline_seconds >= stored.offline_seconds.saturating_add(GUARD_STEP_SECONDS)
            || crossed(self.offline_limit_seconds.saturating_sub(warning))
            || crossed(self.offline_limit_seconds)
    }

    /// The stricter of `link` (from the file) and the guard, for the same
    /// server: the stricter verdict (the guard's when both are as strict),
    /// the larger offline count, the smaller limit. A guard for another
    /// server changes nothing here (the caller replaces such a link).
    pub fn merge_into(&self, link: &mut SavedLink) {
        if link.server != self.server {
            return;
        }
        if self.verdict.rank() >= link.verdict.rank() {
            link.verdict = self.verdict;
        }
        link.link_lost |= self.link_lost;
        link.offline_seconds = link.offline_seconds.max(self.offline_seconds);
        link.offline_limit_seconds = link.offline_limit_seconds.min(
            self.offline_limit_seconds
                .clamp(OFFLINE_LIMIT_BOUNDS.0, OFFLINE_LIMIT_BOUNDS.1),
        );
        link.offline_warning_seconds = link.offline_warning_seconds.min(link.offline_limit_seconds);
    }
}

/// What the seal entry in the secret store says (beside its key): the
/// anchor of the lock state.
///
/// - `link`: the guard of the link while linked. While it is there it wins
///   over the file, whatever server or unlink the file names.
/// - `unlinked`: the server that last unlinked the app, written to the seal
///   entry before the file, so an unlink is proven by the seal entry itself.
///   Only then is a device token for that server a leftover to remove.
/// - `epoch`: see [`Saved::epoch`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealState {
    /// The epoch of the newest file.
    #[serde(default)]
    pub epoch: u64,
    /// The guard of the link.
    #[serde(default)]
    pub link: Option<Guard>,
    /// The server that unlinked the app (while not linked).
    #[serde(default)]
    pub unlinked: Option<String>,
}

impl SealState {
    /// The seal state of `saved`.
    pub fn of(saved: &Saved) -> Self {
        let link = saved.link.as_ref().map(Guard::of);
        Self {
            epoch: saved.epoch,
            unlinked: if link.is_none() {
                saved.unlinked.as_ref().map(|u| u.server.clone())
            } else {
                None
            },
            link,
        }
    }

    /// Whether `self` (the state now) must be written over `stored`.
    pub fn worth_writing(&self, stored: &Self, warning: u64) -> bool {
        self.epoch != stored.epoch
            || self.unlinked != stored.unlinked
            || match (&self.link, &stored.link) {
                (None, None) => false,
                (Some(now), stored) => now.worth_writing(stored.as_ref(), warning),
                (None, Some(_)) => true,
            }
    }
}

/// What [`load`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Loaded {
    /// No file.
    Missing,
    /// The file, and whether its check passed.
    Read {
        /// What it says (bounded).
        saved: Box<Saved>,
        /// The keyed check passed: the app wrote it.
        sealed: bool,
    },
    /// A file that cannot be read (damaged, or from a newer version).
    Unreadable,
}

/// The file as written: the content and its check.
#[derive(Serialize, Deserialize)]
struct OnDisk {
    #[serde(flatten)]
    saved: Saved,
    /// Left out when there is no key: an unsealed file names no check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

/// What the check covers: a fixed label and the content as written.
fn sealed_bytes(saved: &Saved) -> Vec<u8> {
    let mut bytes = b"wemailit-server-link-v1\n".to_vec();
    bytes.extend(serde_json::to_vec(saved).unwrap_or_default());
    bytes
}

fn hmac_key(key: &Secret) -> Option<hmac::Key> {
    let raw = hex_decode(key.expose())?;
    (raw.len() == 32).then(|| hmac::Key::new(hmac::HMAC_SHA256, &raw))
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A new random key for the check (64 hex digits); `None` when the operating
/// system's random source fails.
pub fn new_key() -> Option<Secret> {
    use ring::rand::SecureRandom as _;
    let mut raw = zeroize::Zeroizing::new([0u8; 32]);
    ring::rand::SystemRandom::new().fill(&mut raw[..]).ok()?;
    Some(Secret::new(hex_encode(&raw[..])))
}

/// The check of `saved` with `key`.
pub fn mac(saved: &Saved, key: &Secret) -> Option<String> {
    let key = hmac_key(key)?;
    Some(hex_encode(hmac::sign(&key, &sealed_bytes(saved)).as_ref()))
}

/// Reads `path`, checking it with `key` (no key: never sealed).
pub fn load(path: &Path, key: Option<&Secret>) -> Loaded {
    match std::fs::read(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Loaded::Missing,
        Err(_) => Loaded::Unreadable,
        Ok(bytes) => match serde_json::from_slice::<OnDisk>(&bytes) {
            Ok(disk) if disk.saved.v == SAVED_VERSION => {
                let sealed = match (key.and_then(hmac_key), disk.mac.as_deref().map(hex_decode)) {
                    (Some(key), Some(Some(tag))) => {
                        hmac::verify(&key, &sealed_bytes(&disk.saved), &tag).is_ok()
                    }
                    _ => false,
                };
                let mut saved = disk.saved;
                saved.link = saved.link.map(SavedLink::bounded);
                Loaded::Read {
                    saved: Box::new(saved),
                    sealed,
                }
            }
            _ => Loaded::Unreadable,
        },
    }
}

/// Writes `saved` with its check to `path` (a temporary file of its own,
/// then a rename).
///
/// # Errors
///
/// The I/O error.
pub fn store(path: &Path, saved: &Saved, key: Option<&Secret>) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let disk = OnDisk {
        saved: saved.clone(),
        mac: key.and_then(|k| mac(saved, k)),
    };
    let bytes = serde_json::to_vec_pretty(&disk).map_err(std::io::Error::other)?;
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, bytes)
        .and_then(|()| std::fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
}
