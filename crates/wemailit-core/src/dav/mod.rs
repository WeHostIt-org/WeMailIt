//! The shared base of calendars (`CalDAV`) and contacts (`CardDAV`): an HTTPS
//! `WebDAV` client, discovery of an account's calendars and address books,
//! sync primitives and the stored copy. Calendar and contacts each add their
//! own format (`iCalendar`, `vCard`) on top; nothing here reads either format.
//!
//! # Where WeMailIt asks, and with what
//!
//! - **Only the account's own mail host** (its IMAP host), **only HTTPS on
//!   port [`DAV_PORT`] (443)**, decided in [`crate::net::ConnectPolicy`]'s DAV
//!   rule (`check_dav`): the port must be exactly the DAV port, the host
//!   exactly the account's IMAP host, and that IMAP endpoint itself allowed;
//!   every resolved address is then vetted as for the IMAP endpoint and the
//!   engine connects to the checked address (no second lookup). There is no
//!   address field and nothing a client sends can name another host, port or
//!   scheme. Tests (and the `test-support` feature, refused in release
//!   builds) can move the port with `TestHooks::with_dav_port`.
//! - The certificate is verified against the platform trust store and the
//!   host name, as for mail. No proxy settings are read.
//! - HTTP Basic with the account's saved mail user name and password, sent
//!   only over that TLS connection to that host. A redirect is followed at
//!   most [`MAX_REDIRECTS`] times and only to the same host and port over
//!   HTTPS (so `/.well-known/caldav` → `/`SOGo`/dav/` works); a redirect to
//!   anything else is refused before any connection, so it never receives
//!   the password.
//! - Every `href` the server sends is resolved against the request's address
//!   and must stay on the same host and port, under the discovered home
//!   (collections) or the collection (items); others are ignored and counted.
//!
//! # Discovery ([`OwnerHandle::discover_dav`](crate::OwnerHandle::discover_dav))
//!
//! `/.well-known/caldav` (or `carddav`) → `current-user-principal` →
//! `calendar-home-set` (or `addressbook-home-set`) → the collections in the
//! home; if the well-known address gives nothing usable, `/`SOGo`/dav/` the
//! same way. The outcome is a [`DavDiscovery`]: the collections found, none
//! found (with the addresses tried and why), the sign-in refused (`401` /
//! `403`; mail works with the same password, so the account is **not**
//! marked as needing its password), or the service unavailable
//! ([`DavUnavailable`]: unreachable, no answer, not HTTPS, TLS, not allowed).
//!
//! # Sync ([`OwnerHandle::sync_dav_collection`](crate::OwnerHandle::sync_dav_collection))
//!
//! `sync-collection` (RFC 6578) from the stored token when the collection
//! offers it; a refused token (`DAV:valid-sync-token`) starts again from an
//! empty token (a full listing). Without sync tokens: the `getctag` first
//! (unchanged: nothing more is asked), then a `PROPFIND` listing of every
//! member's `ETag`. Changed items are fetched with `calendar-multiget` /
//! `addressbook-multiget` in batches of at most [`MULTIGET_BATCH`] (halved
//! when an answer is over [`MAX_MULTIGET_BYTES`]; a single item still too
//! large, or a server without multiget, by `GET`), and stored batch by batch
//! exactly as received. The ctag only moves on when every changed item was
//! fetched.
//!
//! A `sync-collection` answer the server cut short (`507` on the collection)
//! is handled one part ("round") at a time: the round's changes are fetched
//! and stored, then the round's token is stored, so a sync that ends after
//! [`MAX_SYNC_ROUNDS`] rounds (or for any other reason) keeps its progress
//! and the next sync continues from the last token whose changes are all
//! stored. A full listing that spans several rounds (and several syncs)
//! marks every member it lists; when its last round is stored, stored items
//! it never listed are removed.
//!
//! # Storage caps
//!
//! Per collection [`MAX_ITEMS_PER_COLLECTION`] and [`MAX_COLLECTION_BYTES`];
//! per account and per owner the `max_dav_*` fields of
//! [`crate::EngineLimits`]. All are checked in the transaction that stores a
//! batch, against running totals kept on each collection. A sync that meets
//! one stops with [`DavSync::TooLargeToKeep`]: what was stored stays, the
//! token does not move past what was not stored, and the next sync stops
//! after its listing, before fetching any item, while the cap is still full.
//!
//! # Round one is read-only
//!
//! Nothing here writes to the server. `PUT` and `DELETE` with `If-Match` /
//! `If-None-Match` exist in the client (crate-private, unused) for the
//! rounds that edit; a redirect answering them is never followed.

pub(crate) mod client;
pub(crate) mod discover;
pub(crate) mod freebusy;
pub(crate) mod sync;
pub(crate) mod xml;

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(dead_code, clippy::unwrap_used, clippy::missing_panics_doc)
)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::model::{AccountId, DavCollectionId, DavItemId};

/// The only port DAV is asked on: HTTPS.
pub const DAV_PORT: u16 = 443;

/// Most redirects followed per request (same host and port only).
pub const MAX_REDIRECTS: usize = 3;

/// Changed items fetched per `multiget` request.
pub const MULTIGET_BATCH: usize = 50;

/// Largest item (one event or card) kept, in bytes.
pub const MAX_ITEM_BYTES: usize = 2 * 1024 * 1024;

/// Most items stored per collection.
pub const MAX_ITEMS_PER_COLLECTION: usize = 50_000;

/// Most bytes of items stored per collection.
pub const MAX_COLLECTION_BYTES: u64 = 256 * 1024 * 1024;

/// Most bytes of items in one page of
/// [`OwnerHandle::dav_items`](crate::OwnerHandle::dav_items) (at least one
/// item is always returned).
pub const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Most collections kept per account and kind.
pub const MAX_COLLECTIONS: usize = 200;

/// How long WeMailIt keeps its copy of an address book or a calendar that
/// discovery no longer lists (gone from the server, or past
/// [`MAX_COLLECTIONS`], [`MAX_HOMES`] or outside its home): 30 days after it
/// went (the owner's decisions of 2026-12-05, address books first, then
/// calendars). While it is kept it is hidden everywhere, never
/// synced or written to, and not counted toward any limit; listed again
/// within that time, it comes back with the same id and its contacts or
/// events. One gone **more than** 30 days is forgotten with them
/// (`Store::forget_gone_collections`). A calendar subscribed by address is
/// never on the mail server, so never gone: its own rule (forgotten 30 days
/// after the subscription is removed) is apart from this one.
pub const GONE_KEEP_SECS: i64 = 30 * 86_400;

/// Most gone collections kept per account and kind (newest first): a server
/// that keeps listing new address books or calendars and dropping them
/// cannot make the kept copies grow without end. The items and bytes of the
/// gone ones of a kind together are also kept within the account's storage
/// caps (`Store::replace_dav_collections`).
pub const MAX_GONE_COLLECTIONS: usize = MAX_COLLECTIONS;

/// Largest answer to a `PROPFIND` or `sync-collection` (listings): room for
/// a listing of [`MAX_ITEMS_PER_COLLECTION`] members at about 640 bytes each
/// (a long `SOGo` item path with its `ETag` and status takes about 300).
pub const MAX_LISTING_BYTES: usize = 32 * 1024 * 1024;

/// Largest answer to one `multiget`. A batch over it is asked again in
/// halves; one item still over it is fetched by `GET` (within
/// [`MAX_ITEM_BYTES`]).
pub const MAX_MULTIGET_BYTES: usize = 4 * 1024 * 1024;

// The limits must fit together: a full listing of the largest collection
// kept must be readable in one answer.
const _: () = assert!(xml::MAX_RESPONSES > MAX_ITEMS_PER_COLLECTION);
const _: () = assert!(xml::MAX_ELEMENTS >= 16 * xml::MAX_RESPONSES);
const _: () = assert!(MAX_LISTING_BYTES >= 640 * xml::MAX_RESPONSES);
const _: () = assert!(MAX_MULTIGET_BYTES > MAX_ITEM_BYTES);

/// Largest answer to the small discovery requests.
pub const MAX_SMALL_BYTES: usize = 1024 * 1024;

/// Largest response head (status line and headers), and most header fields.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Most header fields in a response.
pub const MAX_HEADERS: usize = 100;

/// Most bytes received from the DAV server in one discovery or sync.
pub const MAX_OPERATION_BYTES: u64 = 512 * 1024 * 1024;

/// Most requests in one discovery or sync.
pub const MAX_OPERATION_REQUESTS: u32 = 3_000;

/// Most rounds of a truncated `sync-collection` answer (`507` on the
/// collection) followed in one sync. Each round's progress is kept; the
/// next sync continues where this one stopped.
pub const MAX_SYNC_ROUNDS: usize = 50;

/// Most homes read from one `*-home-set`.
pub const MAX_HOMES: usize = 4;

/// Longest `href` used, in bytes, as the server sent it and once resolved
/// (the path the store keeps): 2,000 (the store's limit on a whole index
/// key, `MAX_INDEXED_TEXT_BYTES`), so
/// its key fits one PostgreSQL index entry (with the room a file name the
/// engine adds for a new item needs) on both back ends. Items and
/// collections with longer ones are left out.
pub const MAX_HREF_BYTES: usize = crate::store::MAX_INDEXED_TEXT_BYTES;
/// Longest `ETag` kept.
pub const MAX_ETAG_BYTES: usize = 512;
/// Longest ctag or sync-token kept.
pub const MAX_TOKEN_BYTES: usize = 4096;
/// Longest display name kept, in characters.
pub const MAX_NAME_CHARS: usize = 256;

/// Time limits of one request and of a whole operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DavTimes {
    /// Connecting and the TLS handshake, each.
    pub connect: Duration,
    /// From sending a request to the answer's head.
    pub head: Duration,
    /// Longest pause between two parts of an answer's body.
    pub idle: Duration,
    /// One request, from sending to the end of its answer.
    pub request: Duration,
    /// A whole discovery.
    pub discovery: Duration,
    /// A whole sync of one collection.
    pub sync: Duration,
}

impl Default for DavTimes {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            head: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            request: Duration::from_secs(120),
            discovery: Duration::from_secs(90),
            sync: Duration::from_secs(600),
        }
    }
}

/// Calendars or contacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DavKind {
    /// `CalDAV` calendars.
    Calendar,
    /// `CardDAV` address books.
    Contacts,
}

impl DavKind {
    /// `calendar` or `contacts` (as stored).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calendar => "calendar",
            Self::Contacts => "contacts",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "calendar" => Some(Self::Calendar),
            "contacts" => Some(Self::Contacts),
            _ => None,
        }
    }

    /// The RFC 6764 well-known path.
    pub fn well_known(self) -> &'static str {
        match self {
            Self::Calendar => "/.well-known/caldav",
            Self::Contacts => "/.well-known/carddav",
        }
    }
}

/// The fallback asked when the well-known address gives nothing usable:
/// `SOGo`'s DAV root, as Mailcow serves it.
pub const SOGO_DAV_PATH: &str = "/SOGo/dav/";

/// A stored calendar or address book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DavCollection {
    /// Local id.
    pub id: DavCollectionId,
    /// The account it belongs to.
    pub account: AccountId,
    /// Calendar or address book.
    pub kind: DavKind,
    /// Its path on the account's mail host (as the server wrote it).
    pub href: String,
    /// The server's name for it (control characters removed, at most
    /// [`MAX_NAME_CHARS`]).
    pub display_name: Option<String>,
    /// The server's colour (`calendar-color`), as `#rrggbb`, when offered.
    pub color: Option<String>,
    /// Calendar components it holds (`VEVENT`, `VTODO` …); empty when the
    /// server does not say (then any).
    pub components: Vec<String>,
    /// The person may not change it (from `current-user-privilege-set`: no
    /// `write`, `write-content` or `all`). `false` when the server does not
    /// say.
    pub read_only: bool,
    /// Shown or hidden in WeMailIt (never sent to the server). New
    /// collections are shown.
    pub shown: bool,
    /// When it was last synced completely (Unix seconds).
    pub last_synced_at: Option<i64>,
}

/// One stored item (event or card), exactly as the server sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DavItem {
    /// Local id.
    pub id: DavItemId,
    /// Its collection.
    pub collection: DavCollectionId,
    /// Its path on the account's mail host.
    pub href: String,
    /// The server's `ETag`, when it sent one.
    pub etag: Option<String>,
    /// The raw `iCalendar` or `vCard` bytes, byte for byte.
    pub raw: Vec<u8>,
    /// When a sync last saw it (Unix seconds).
    pub last_seen: i64,
}

/// Why the account's DAV service could not be used. A state, not an error:
/// what was synced before stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DavUnavailable {
    /// Nothing accepted the connection, or it broke off.
    Unreachable,
    /// The server did not answer in time.
    NoAnswer,
    /// Something answered on port 443, but not with TLS.
    NotHttps,
    /// TLS failed: the certificate could not be verified, or the handshake
    /// broke.
    Tls,
    /// The connection rules of this WeMailIt do not allow the address.
    NotAllowed,
}

/// One address tried during discovery, for the "none found" page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DavTried {
    /// `https://<mail host>/.well-known/caldav` and the like (always the
    /// account's own host and one of WeMailIt's fixed paths).
    pub url: String,
    /// What came back.
    pub reason: DavTriedReason,
}

/// What an address tried during discovery gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DavTriedReason {
    /// `404` or `410`.
    NotFound,
    /// Sent on to another host, port or scheme, which WeMailIt does not follow.
    RedirectRefused,
    /// An answer that is not a usable DAV answer.
    NotDav,
    /// No `current-user-principal` (or one on another host).
    NoPrincipal,
    /// No calendar or address book home for the person.
    NoHome,
}

/// What [`OwnerHandle::discover_dav`](crate::OwnerHandle::discover_dav) found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
#[non_exhaustive]
pub enum DavDiscovery {
    /// The service and the person's home were found; these are its
    /// collections of the kind asked (possibly none), as now stored.
    Found {
        /// The collections, stored.
        collections: Vec<DavCollection>,
        /// Collections the server listed that WeMailIt ignored: outside the
        /// home or the host, or past [`MAX_COLLECTIONS`].
        skipped: u32,
    },
    /// No calendar or contacts service on the account's mail host.
    NoneFound {
        /// What was asked, in order.
        tried: Vec<DavTried>,
    },
    /// The service refused the saved mail password (`401` / `403`). A
    /// refusal at the well-known address still tries `SOGo`'s DAV root; this
    /// is the outcome when nothing was found and at least one address
    /// refused the sign-in.
    SignInRefused,
    /// The service could not be reached.
    Unavailable {
        /// Why.
        reason: DavUnavailable,
    },
}

/// How a sync found the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DavSyncMethod {
    /// `sync-collection` from a stored token.
    SyncToken,
    /// A full `sync-collection` listing (first sync, or a refused token).
    FullSync,
    /// The ctag had not changed: nothing else was asked.
    Unchanged,
    /// The ctag changed (or there is none): every member's `ETag` was listed.
    EtagListing,
}

/// What a sync of one collection did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DavSyncReport {
    /// How the changes were found.
    pub method: DavSyncMethod,
    /// Items stored new or changed.
    pub changed: u32,
    /// Items removed.
    pub removed: u32,
    /// Items larger than [`MAX_ITEM_BYTES`], not stored.
    pub too_large: u32,
    /// The stored token was refused and a full listing was made.
    pub token_refused: bool,
    /// Every change was fetched and stored; the sync token or ctag moved on
    /// to the server's current state. `false` when the server left items
    /// out, a storage cap was reached, or the server's changes came in more
    /// parts than one sync reads ([`MAX_SYNC_ROUNDS`]): what was stored is
    /// kept, with the last token that is safe to continue from, and the
    /// next sync continues.
    pub complete: bool,
}

/// Which storage cap a sync reached ([`DavSync::TooLargeToKeep`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DavStorageLimit {
    /// [`MAX_ITEMS_PER_COLLECTION`] or [`MAX_COLLECTION_BYTES`].
    Collection,
    /// [`EngineLimits::max_dav_items_per_account`](crate::EngineLimits::max_dav_items_per_account)
    /// or
    /// [`EngineLimits::max_dav_bytes_per_account`](crate::EngineLimits::max_dav_bytes_per_account).
    Account,
    /// [`EngineLimits::max_dav_items_per_owner`](crate::EngineLimits::max_dav_items_per_owner)
    /// or
    /// [`EngineLimits::max_dav_bytes_per_owner`](crate::EngineLimits::max_dav_bytes_per_owner).
    Owner,
}

/// What [`OwnerHandle::sync_dav_collection`](crate::OwnerHandle::sync_dav_collection) did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
#[non_exhaustive]
pub enum DavSync {
    /// Synced.
    Synced(DavSyncReport),
    /// Too large to keep: a storage cap was reached. What was stored stays
    /// (including what this sync stored before the cap), the token does not
    /// move past what was not stored, and syncs of this collection stop after
    /// their listing, without fetching any item, while the cap is still full.
    TooLargeToKeep {
        /// The cap reached.
        limit: DavStorageLimit,
        /// What this sync did before it stopped (`complete` is `false`).
        report: DavSyncReport,
    },
    /// The service refused the saved mail password (`401` / `403`).
    SignInRefused,
    /// The service could not be reached; the stored copy is unchanged.
    Unavailable {
        /// Why.
        reason: DavUnavailable,
    },
}

/// Why a DAV exchange failed, when it is a state rather than an error: the
/// transport (connect, TLS, a broken connection, no answer in time).
pub(crate) fn unavailable(err: &Error) -> Option<DavUnavailable> {
    let Error::Connect {
        server: "DAV",
        source,
    } = err
    else {
        return None;
    };
    Some(match source.as_ref() {
        Error::PolicyDenied(_) => DavUnavailable::NotAllowed,
        Error::Tls(_) => DavUnavailable::Tls,
        Error::Insecure(_) => DavUnavailable::NotHttps,
        Error::Timeout(_) => DavUnavailable::NoAnswer,
        _ => DavUnavailable::Unreachable,
    })
}

/// The refusal of the sign-in (`401` / `403`), carried as an error inside
/// this module and turned into a state by the engine. No server text.
pub(crate) fn sign_in_refused() -> Error {
    Error::AuthenticationFailed(String::new())
}

/// The mail host as stored with a collection and compared on every use:
/// lower case, without a trailing dot or brackets.
pub(crate) fn host_key(host: &str) -> String {
    let trimmed = host.trim().trim_end_matches('.');
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(trimmed);
    bare.to_ascii_lowercase()
}

/// A path in a form that compares equal for equivalent spellings: escapes
/// of unreserved characters and of the sub-delimiters, `:` and `@` (all
/// allowed as they are in a path segment) are decoded, other escapes upper
/// cased. `/`, `%`, `?`, `#` and non-ASCII bytes are never decoded, so the
/// segments stay what the server meant.
pub(crate) fn path_key(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = String::with_capacity(path.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                let byte = u8::try_from(h * 16 + l).unwrap_or(0);
                let plain = byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&byte);
                if plain {
                    out.push(char::from(byte));
                } else {
                    out.push('%');
                    out.push(char::from(bytes[i + 1].to_ascii_uppercase()));
                    out.push(char::from(bytes[i + 2].to_ascii_uppercase()));
                }
                i += 3;
                continue;
            }
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    // Non-ASCII never occurs in a path the URL parser produced; keep the
    // original if it did, so nothing is mangled.
    if path.is_ascii() {
        out
    } else {
        path.to_owned()
    }
}

/// Whether the path with key `key` is strictly inside the one with key
/// `parent` (a collection inside its home, an item inside its collection).
pub(crate) fn is_inside(key: &str, parent: &str) -> bool {
    let parent = parent.trim_end_matches('/');
    key.len() > parent.len() + 1
        && key.starts_with(parent)
        && key.as_bytes().get(parent.len()) == Some(&b'/')
}

/// Whether two keys name the same collection (with or without the trailing
/// slash).
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Text from the server for display: trimmed, control characters removed,
/// at most `max` characters; `None` when nothing is left.
pub(crate) fn clean_text(text: &str, max: usize) -> Option<String> {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect();
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// An opaque value from the server (`ETag`, ctag, sync-token): trimmed, at
/// most `max` bytes, no control characters; else `None`.
pub(crate) fn opaque(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= max && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

/// A colour from `calendar-color` as `#rrggbb` (the alpha of `#rrggbbaa`
/// dropped); anything else is `None`.
pub(crate) fn colour(text: &str) -> Option<String> {
    let text = text.trim();
    let hex = text.strip_prefix('#')?;
    if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", hex[..6].to_ascii_lowercase()))
}
