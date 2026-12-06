//! The stored calendars and address books (DAV, [`crate::dav`]) and their
//! items. Every lookup by a caller's id joins `accounts` on the owner. Every
//! write checks, inside its own transaction (so nothing can change in
//! between), that the account belongs to the owner, that its mail host is
//! still the one the data came from, and (for a collection's items) that
//! the collection still belongs to that account and host.
//!
//! Each collection keeps running totals of its items (`item_count`,
//! `item_bytes`: the raw bytes plus the bytes of its search index), kept
//! by triggers in the same transaction as every write
//! (migration 8). The storage caps are checked against them: per
//! collection, and per account and per owner as sums over their
//! collections (at most [`crate::dav::MAX_COLLECTIONS`] per account and
//! kind), never by counting items.
//!
//! An address book or a calendar that discovery no longer lists is kept for
//! 30 days, marked gone (`gone_at`, migration 32, [`crate::dav::GONE_KEEP_SECS`]):
//! every read, sync, write and cap of this module and of the contacts and
//! calendar stores leaves it out, as if it were not here, until it is listed
//! again or forgotten. Calendars subscribed by address are never marked.

use std::collections::HashMap;
use std::fmt::Write as _;

use std::ops::ControlFlow;

use wemailit_sql::{params, Conn, OptionalExt, Row};

use super::SqlResult;

use super::{from_json, now, Store};
use crate::config::AccountConfig;
use crate::dav::discover::FoundCollection;
use crate::dav::{
    host_key, DavCollection, DavItem, DavKind, DavStorageLimit, MAX_COLLECTION_BYTES,
    MAX_ITEMS_PER_COLLECTION, MAX_PAGE_BYTES,
};
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId, DavItemId, Paging};
use crate::owner::OwnerId;

/// A stored collection with its sync state (engine use).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredCollection {
    pub public: DavCollection,
    /// The mail host it was found on ([`host_key`]).
    pub host: String,
    pub home: String,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
    pub sync_supported: bool,
    /// The mark of the full listing in progress (or the last one).
    pub sync_gen: i64,
    /// A full listing spans syncs: continue it from `sync_token`, marking
    /// members with `sync_gen`.
    pub full_pending: bool,
}

/// What an item is indexed as: read from it BEFORE the store is asked
/// ([`ItemIndex::of`], on the blocking pool), never while the store's
/// writer is held, so a slow or faulty reading of one item never stops the
/// store for everyone.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // built once per item, moved, never kept in bulk
pub(crate) enum ItemIndex {
    /// The card of an address book item.
    Contact(crate::contacts::IndexRow),
    /// The events of a calendar item (none when it cannot be read: it is
    /// stored raw without events).
    Events(Vec<crate::calendar::event::IndexRow>),
}

impl ItemIndex {
    /// Reads the index of an item of a collection of `kind` (a panic in
    /// the reading makes the item unreadable, nothing more).
    pub(crate) fn of(kind: DavKind, raw: &[u8]) -> Self {
        match kind {
            DavKind::Contacts => Self::Contact(crate::contacts::index_row_guarded(raw)),
            DavKind::Calendar => {
                Self::Events(crate::calendar::event::index_rows_guarded(raw).unwrap_or_default())
            }
        }
    }

    /// Bytes the index of the item stored at `key` takes, counted with the
    /// item against the caps (a card's file name is kept in its index).
    fn stored_bytes_at(&self, key: &str) -> usize {
        match self {
            Self::Contact(row) => {
                row.stored_bytes() + crate::contacts::vcard::file_key(key).map_or(0, |k| k.len())
            }
            Self::Events(rows) => rows
                .iter()
                .map(crate::calendar::event::IndexRow::stored_bytes)
                .sum(),
        }
    }
}

/// One item to store, with its index read beforehand.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NewItem<'a> {
    pub href: &'a str,
    pub key: &'a str,
    pub etag: Option<&'a str>,
    pub raw: &'a [u8],
    pub index: &'a ItemIndex,
}

/// One storage cap: most items and most bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cap {
    pub items: u64,
    pub bytes: u64,
}

/// The storage caps a batch is stored within.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DavCaps {
    pub collection: Cap,
    pub account: Cap,
    pub owner: Cap,
}

impl DavCaps {
    /// The per-collection constants and the engine's account and owner caps.
    pub(crate) fn new(account: Cap, owner: Cap) -> Self {
        Self {
            collection: Cap {
                items: u64::try_from(MAX_ITEMS_PER_COLLECTION).unwrap_or(u64::MAX),
                bytes: MAX_COLLECTION_BYTES,
            },
            account,
            owner,
        }
    }
}

/// Items and bytes in use (collection, account or owner).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Usage {
    items: i64,
    bytes: i64,
}

impl Usage {
    /// Whether this use is over `cap`.
    fn over(self, cap: Cap) -> bool {
        u64::try_from(self.items).unwrap_or(0) > cap.items
            || u64::try_from(self.bytes).unwrap_or(0) > cap.bytes
    }

    /// Whether `cap` is used up: not one more item, or no byte left.
    fn full(self, cap: Cap) -> bool {
        u64::try_from(self.items).unwrap_or(0) >= cap.items
            || u64::try_from(self.bytes).unwrap_or(0) >= cap.bytes
    }

    fn plus(self, items: i64, bytes: i64) -> Self {
        Self {
            items: self.items + items,
            bytes: self.bytes + bytes,
        }
    }
}

/// Most keys one statement of [`stored_sizes`] looks up (one bound
/// parameter each, far under SQLite's 32,766).
const SIZE_KEYS: usize = 500;

/// Most items one statement of [`write_items`] writes (8 bound parameters
/// each).
const ITEM_ROWS: usize = 100;

/// The stored size of each of `items` already in collection `id`, by key
/// (inside the caller's transaction).
fn stored_sizes(
    tx: &Conn,
    id: DavCollectionId,
    items: &[NewItem<'_>],
) -> Result<HashMap<String, i64>> {
    let mut keys: Vec<&str> = items.iter().map(|i| i.key).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut out = HashMap::with_capacity(keys.len());
    for chunk in keys.chunks(SIZE_KEYS) {
        let mut sql = String::from(
            "SELECT href_key, size FROM dav_items WHERE collection_id = ? AND href_key IN (",
        );
        for n in 0..chunk.len() {
            sql.push_str(if n == 0 { "?" } else { ", ?" });
        }
        sql.push(')');
        let mut values: Vec<wemailit_sql::Value> = Vec::with_capacity(chunk.len() + 1);
        values.push(wemailit_sql::Value::Integer(id.0));
        values.extend(
            chunk
                .iter()
                .map(|k| wemailit_sql::Value::Text((*k).to_owned())),
        );
        let rows: Vec<(String, i64)> = tx
            .prepare(&sql)?
            .query_map(wemailit_sql::params_from_iter(values.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<SqlResult<_>>()?;
        out.extend(rows);
    }
    Ok(out)
}

/// Writes (adds or replaces) the items `keep` (each with its counted size)
/// in collection `id` of `account` at `at`, in order; returns their row
/// ids, in the same order. Several items per statement when no key is
/// named twice (PostgreSQL refuses a statement that changes one row twice),
/// else one statement each, in order.
fn write_items(
    tx: &Conn,
    id: DavCollectionId,
    account: AccountId,
    at: i64,
    keep: &[(&NewItem<'_>, i64)],
) -> Result<Vec<i64>> {
    const UPSERT: &str = "ON CONFLICT (collection_id, href_key) DO UPDATE SET \
         href = excluded.href, etag = excluded.etag, size = excluded.size, \
         last_seen = excluded.last_seen, raw = excluded.raw";
    let mut unique: Vec<&str> = keep.iter().map(|(i, _)| i.key).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() < keep.len() {
        let mut ids = Vec::with_capacity(keep.len());
        for (item, size) in keep {
            let item_id: i64 = tx
                .prepare_cached(&format!(
                    "INSERT INTO dav_items (collection_id, account_id, href, href_key, etag, \
                         size, last_seen, raw) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) {UPSERT} RETURNING id"
                ))?
                .query_row(
                    params![id.0, account.0, item.href, item.key, item.etag, size, at, item.raw],
                    |r| r.get(0),
                )?;
            ids.push(item_id);
        }
        return Ok(ids);
    }
    let mut by_key: HashMap<String, i64> = HashMap::with_capacity(keep.len());
    for chunk in keep.chunks(ITEM_ROWS) {
        let mut sql = String::from(
            "INSERT INTO dav_items (collection_id, account_id, href, href_key, etag, size, \
                 last_seen, raw) VALUES ",
        );
        let mut values: Vec<wemailit_sql::Value> = Vec::with_capacity(chunk.len() * 8);
        for (n, (item, size)) in chunk.iter().enumerate() {
            sql.push_str(if n == 0 {
                "(?, ?, ?, ?, ?, ?, ?, ?)"
            } else {
                ", (?, ?, ?, ?, ?, ?, ?, ?)"
            });
            values.extend([
                wemailit_sql::Value::Integer(id.0),
                wemailit_sql::Value::Integer(account.0),
                wemailit_sql::Value::Text(item.href.to_owned()),
                wemailit_sql::Value::Text(item.key.to_owned()),
                item.etag.map_or(wemailit_sql::Value::Null, |e| {
                    wemailit_sql::Value::Text(e.to_owned())
                }),
                wemailit_sql::Value::Integer(*size),
                wemailit_sql::Value::Integer(at),
                wemailit_sql::Value::Blob(item.raw.to_vec()),
            ]);
        }
        let _ = write!(sql, " {UPSERT} RETURNING href_key, id");
        let rows: Vec<(String, i64)> = if chunk.len() == ITEM_ROWS {
            tx.prepare_cached(&sql)?
        } else {
            tx.prepare(&sql)?
        }
        .query_map(wemailit_sql::params_from_iter(values.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<SqlResult<_>>()?;
        by_key.extend(rows);
    }
    keep.iter()
        .map(|(item, _)| {
            by_key.get(item.key).copied().ok_or_else(|| {
                crate::error::Error::Internal("a written item's id did not come back".into())
            })
        })
        .collect()
}

/// What [`Store::store_dav_items`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ItemsStored {
    pub stored: u32,
    /// The cap that left some out.
    pub limit: Option<DavStorageLimit>,
}

/// What a round of a sync leaves as the collection's sync state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncState<'a> {
    /// Something of this round was not stored: the state stays.
    Keep,
    /// Every change up to this token is stored, but there is more: store
    /// the token to continue from.
    Resume(&'a str),
    /// Every change is stored: the new token and ctag, the time, and the end
    /// of a full listing (items it never listed are removed).
    Complete {
        token: Option<&'a str>,
        ctag: Option<&'a str>,
    },
}

/// How a round of a sync ends ([`Store::end_dav_round`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SyncEnd<'a> {
    /// Keys of members gone from the server.
    pub removed: &'a [String],
    /// Keys of members a full listing listed in this round (marked seen).
    pub seen: &'a [String],
    /// The mark of the full listing in progress, if one is.
    pub full_gen: Option<i64>,
    pub state: SyncState<'a>,
}

const COLLECTION_COLUMNS: &str = "c.id, c.account_id, c.kind, c.href, c.display_name, c.color, \
     c.components, c.read_only, c.shown, c.last_synced_at, c.host, c.home, c.ctag, \
     c.sync_token, c.sync_supported, c.sync_gen, c.full_pending";

fn collection_row(r: &Row<'_>) -> SqlResult<StoredCollection> {
    let kind: String = r.get(2)?;
    let kind = DavKind::parse(&kind).ok_or_else(|| wemailit_sql::Error::Column {
        index: 2,
        reason: "unknown DAV kind".into(),
    })?;
    let components: String = r.get(6)?;
    Ok(StoredCollection {
        public: DavCollection {
            id: DavCollectionId(r.get(0)?),
            account: AccountId(r.get(1)?),
            kind,
            href: r.get(3)?,
            display_name: r.get(4)?,
            color: r.get(5)?,
            components: components
                .split(',')
                .filter(|c| !c.is_empty())
                .map(str::to_owned)
                .collect(),
            read_only: r.get(7)?,
            shown: r.get(8)?,
            last_synced_at: r.get(9)?,
        },
        host: r.get(10)?,
        home: r.get(11)?,
        ctag: r.get(12)?,
        sync_token: r.get(13)?,
        sync_supported: r.get(14)?,
        sync_gen: r.get(15)?,
        full_pending: r.get(16)?,
    })
}

/// The current mail host ([`host_key`]) of account `id` if it belongs to
/// `owner`, read on `conn` (inside the caller's transaction).
pub(super) fn account_host(conn: &Conn, owner: &OwnerId, id: AccountId) -> Result<Option<String>> {
    let json: Option<String> = conn
        .prepare_cached("SELECT config_json FROM accounts WHERE id = ?1 AND owner = ?2")?
        .query_row(params![id.0, owner.as_str()], |r| r.get(0))
        .optional()?;
    let Some(json) = json else {
        return Ok(None);
    };
    let config: AccountConfig = from_json(&json)?;
    Ok(Some(host_key(&config.imap.host)))
}

/// Whether, on `conn` (inside the caller's transaction), collection `id`
/// still belongs to account `account` of `owner` and was found on `host`,
/// and the account still points at `host`.
fn collection_current(
    conn: &Conn,
    owner: &OwnerId,
    account: AccountId,
    id: DavCollectionId,
    host: &str,
) -> Result<bool> {
    if account_host(conn, owner, account)?.as_deref() != Some(host) {
        return Ok(false);
    }
    // A gone address book or calendar ([`crate::dav::GONE_KEEP_SECS`]) is
    // never synced or written to: as if it were not here.
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM dav_collections WHERE id = ?1 AND account_id = ?2 AND host = ?3 \
                 AND gone_at IS NULL",
        )?
        .query_row(params![id.0, account.0, host], |_| Ok(()))
        .optional()?
        .is_some())
}

/// [`collection_current`] for the other store modules.
pub(super) fn collection_is_current(
    conn: &Conn,
    owner: &OwnerId,
    account: AccountId,
    id: DavCollectionId,
    host: &str,
) -> Result<bool> {
    collection_current(conn, owner, account, id, host)
}

/// Deletes gone collection `id` (an address book or a calendar of the mail
/// server, never a subscription: those are never marked gone) with its
/// items, and so its contacts index or its events and their reminder
/// states (`ON DELETE CASCADE`), inside the caller's transaction.
fn drop_gone(tx: &Conn, id: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM dav_items WHERE collection_id = ?1 AND collection_id IN \
             (SELECT id FROM dav_collections WHERE id = ?1 AND gone_at IS NOT NULL \
                 AND subscribed = 0)",
        [id],
    )?;
    tx.execute(
        "DELETE FROM dav_collections WHERE id = ?1 AND gone_at IS NOT NULL AND subscribed = 0",
        [id],
    )?;
    Ok(())
}

/// Deletes the collections of `kind` of `owner` (of account `account` only,
/// if given) gone **more than** [`crate::dav::GONE_KEEP_SECS`] before `at`,
/// inside the caller's transaction ([`Store::forget_gone_collections`]).
fn forget_gone(
    tx: &Conn,
    owner: &OwnerId,
    kind: DavKind,
    account: Option<AccountId>,
    at: i64,
) -> Result<u32> {
    const OLD: &str = "SELECT c.id FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
         WHERE a.owner = ?1 AND c.kind = ?3 AND c.subscribed = 0 \
             AND c.gone_at IS NOT NULL AND c.gone_at < ?2";
    let cut = at - crate::dav::GONE_KEEP_SECS;
    let old: Vec<i64> = match account {
        Some(account) => tx
            .prepare_cached(&format!("{OLD} AND c.account_id = ?4 ORDER BY c.id"))?
            .query_map(
                params![owner.as_str(), cut, kind.as_str(), account.0],
                |r| r.get(0),
            )?
            .collect::<SqlResult<_>>()?,
        None => tx
            .prepare_cached(&format!("{OLD} ORDER BY c.id"))?
            .query_map(params![owner.as_str(), cut, kind.as_str()], |r| r.get(0))?
            .collect::<SqlResult<_>>()?,
    };
    for id in &old {
        drop_gone(tx, *id)?;
    }
    Ok(u32::try_from(old.len()).unwrap_or(u32::MAX))
}

/// Keeps at most [`crate::dav::MAX_GONE_COLLECTIONS`] gone collections of
/// `kind` of account `account`, holding at most `cap` together (items and
/// bytes), the latest gone first; the others are deleted with their
/// contacts or events before their 30 days (inside the caller's
/// transaction). So a server that keeps listing new address books or
/// calendars and dropping them cannot make WeMailIt's kept copies grow
/// without end, while gone ones never count toward the caps of the ones
/// still listed.
fn bound_gone(tx: &Conn, account: AccountId, kind: DavKind, cap: Cap) -> Result<()> {
    let gone: Vec<(i64, i64, i64)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT id, item_count, item_bytes FROM dav_collections \
             WHERE account_id = ?1 AND kind = ?2 AND subscribed = 0 \
                 AND gone_at IS NOT NULL \
             ORDER BY gone_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![account.0, kind.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<SqlResult<_>>()?
    };
    let mut kept = Usage::default();
    let mut full = false;
    for (n, (id, items, bytes)) in gone.into_iter().enumerate() {
        let next = kept.plus(items, bytes);
        if !full && n < crate::dav::MAX_GONE_COLLECTIONS && !next.over(cap) {
            kept = next;
            continue;
        }
        // From the first one that does not fit, the older ones go too: one
        // is never kept in place of a later one.
        full = true;
        drop_gone(tx, id)?;
    }
    Ok(())
}

/// The use of collection `id`, of account `account`, and of all of
/// `owner`'s accounts, from the running totals. Gone address books and
/// calendars ([`crate::dav::GONE_KEEP_SECS`]) are not counted.
fn usage(
    conn: &Conn,
    owner: &OwnerId,
    account: AccountId,
    id: DavCollectionId,
) -> Result<(Usage, Usage, Usage)> {
    let row = |r: &Row<'_>| {
        Ok(Usage {
            items: r.get(0)?,
            bytes: r.get(1)?,
        })
    };
    let collection = conn
        .prepare_cached("SELECT item_count, item_bytes FROM dav_collections WHERE id = ?1")?
        .query_row([id.0], row)
        .optional()?
        .unwrap_or_default();
    let account = conn
        .prepare_cached(
            "SELECT COALESCE(SUM(item_count), 0), COALESCE(SUM(item_bytes), 0) \
             FROM dav_collections WHERE account_id = ?1 AND gone_at IS NULL",
        )?
        .query_row([account.0], row)?;
    let owner = conn
        .prepare_cached(
            "SELECT COALESCE(SUM(c.item_count), 0), COALESCE(SUM(c.item_bytes), 0) \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             WHERE a.owner = ?1 AND c.gone_at IS NULL",
        )?
        .query_row([owner.as_str()], row)?;
    Ok((collection, account, owner))
}

impl Store {
    /// The account's current mail host ([`host_key`]) if account `id`
    /// belongs to `owner` (reads only).
    fn dav_host(&self, owner: &OwnerId, id: AccountId) -> Result<Option<String>> {
        account_host(&self.conn, owner, id)
    }

    /// Replaces the stored collections of `kind` of account `id` of `owner`
    /// with `found` (a whole discovery on `host`; a failed or partial one
    /// never comes here): known ones (by `href_key`) keep their id,
    /// shown/hidden choice, items and sync state; new ones are shown and
    /// start without a token.
    ///
    /// Ones no longer found (address books and calendars alike) are marked
    /// gone ([`crate::dav::GONE_KEEP_SECS`]) and keep their contacts or
    /// events, hidden, for 30 days. A gone one found again comes back with
    /// its id and items; its sync token, ctag and its items' `ETag`s are
    /// dropped, so its next sync lists and fetches every item again rather
    /// than trust what it had (one made again at the same path may reuse
    /// old `ETag`s). Gone ones of `kind` past 30 days, or past
    /// [`crate::dav::MAX_GONE_COLLECTIONS`] or `gone_cap` together (newest
    /// kept first), are forgotten here. Calendars subscribed by address are
    /// never on the mail server: never marked, kept or forgotten here.
    /// `None` when the account is gone or now points at another host
    /// (checked in the transaction).
    pub fn replace_dav_collections(
        &mut self,
        owner: &OwnerId,
        id: AccountId,
        kind: DavKind,
        host: &str,
        found: &[FoundCollection],
        gone_cap: Cap,
    ) -> Result<Option<Vec<DavCollection>>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if account_host(&tx, owner, id)?.as_deref() != Some(host) {
            return Ok(None);
        }
        let at = now();
        // Ones gone more than 30 days are forgotten first: listed again
        // now, such a one comes back as a new one, without its old copy.
        forget_gone(&tx, owner, kind, Some(id), at)?;
        let keys: Vec<&str> = found.iter().map(|c| c.key.as_str()).collect();
        // Mail-server collections of this kind stored now: id, key, whether
        // marked gone. Calendars subscribed by address are never on the
        // server, never touched here.
        let stored: Vec<(i64, String, bool)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT id, href_key, gone_at IS NOT NULL FROM dav_collections \
                 WHERE account_id = ?1 AND kind = ?2 AND subscribed = 0",
            )?;
            let rows = stmt.query_map(params![id.0, kind.as_str()], |r| {
                Ok((r.get::<i64>(0)?, r.get::<String>(1)?, r.get::<bool>(2)?))
            })?;
            rows.collect::<SqlResult<_>>()?
        };
        // Gone ones listed again: back, to be fetched afresh.
        for (back, _, _) in stored
            .iter()
            .filter(|(_, key, gone)| *gone && keys.contains(&key.as_str()))
        {
            tx.execute(
                "UPDATE dav_collections SET gone_at = NULL, sync_token = NULL, ctag = NULL, \
                     full_pending = 0 \
                 WHERE id = ?1",
                [back],
            )?;
            tx.execute(
                "UPDATE dav_items SET etag = NULL WHERE collection_id = ?1",
                [back],
            )?;
        }
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO dav_collections (account_id, kind, host, href, href_key, home, \
                     display_name, color, components, read_only, sync_supported, discovered_at, \
                     shown, shared) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
                 ON CONFLICT (account_id, kind, href_key) DO UPDATE SET \
                     host = excluded.host, href = excluded.href, home = excluded.home, \
                     display_name = excluded.display_name, color = excluded.color, \
                     components = excluded.components, read_only = excluded.read_only, \
                     sync_supported = excluded.sync_supported, \
                     discovered_at = excluded.discovered_at, shared = excluded.shared",
            )?;
            for c in found {
                upsert.execute(params![
                    id.0,
                    kind.as_str(),
                    host,
                    c.href,
                    c.key,
                    c.home,
                    c.display_name,
                    c.color,
                    c.components.join(","),
                    c.read_only,
                    c.sync_supported,
                    at,
                    // A new calendar shared read-only starts hidden (own
                    // ones and address books start shown); a calendar found
                    // before keeps its choice.
                    !(kind == DavKind::Calendar && c.read_only),
                    c.shared
                ])?;
            }
        }
        // No longer listed (and not gone already: a gone one keeps the time
        // it went): kept, hidden, with their contacts or events.
        let stale: Vec<i64> = stored
            .iter()
            .filter(|(_, key, gone)| !*gone && !keys.contains(&key.as_str()))
            .map(|(stale, _, _)| *stale)
            .collect();
        for stale_id in stale {
            tx.execute(
                "UPDATE dav_collections SET gone_at = ?2 WHERE id = ?1 AND subscribed = 0",
                params![stale_id, at],
            )?;
        }
        bound_gone(&tx, id, kind, gone_cap)?;
        tx.commit()?;
        Ok(Some(self.dav_collections(owner, id, kind)?))
    }

    /// **The one place gone address books and calendars are forgotten by
    /// age** ([`crate::dav::GONE_KEEP_SECS`], the owner's decisions): the
    /// collections of `kind` of `owner` gone **more than** 30 days before
    /// `at` are deleted with their contacts or events (WeMailIt's copy only;
    /// nothing is deleted on the mail server). One gone exactly 30 days ago
    /// is still kept. Run by each contacts or calendar sync of the owner
    /// (also when discovery fails) and by every discovery of that kind,
    /// never by a read. Subscriptions are never touched (their own rule,
    /// [`Store::forget_expired_removed_subscriptions`]). Returns how many
    /// went.
    pub(crate) fn forget_gone_collections(
        &mut self,
        owner: &OwnerId,
        kind: DavKind,
        at: i64,
    ) -> Result<u32> {
        let tx = super::sql::write_tx(&self.conn)?;
        let n = forget_gone(&tx, owner, kind, None, at)?;
        tx.commit()?;
        Ok(n)
    }

    /// The stored collections of `kind` of account `id` of `owner` (on the
    /// account's current host), in the order found: the mail server's only
    /// (what a sync goes through; a calendar subscribed by address is never
    /// asked of the mail server), never a gone one.
    pub fn dav_collections(
        &self,
        owner: &OwnerId,
        id: AccountId,
        kind: DavKind,
    ) -> Result<Vec<DavCollection>> {
        let Some(host) = self.dav_host(owner, id)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLLECTION_COLUMNS} FROM dav_collections c \
             JOIN accounts a ON a.id = c.account_id \
             WHERE c.account_id = ?1 AND a.owner = ?2 AND c.kind = ?3 AND c.host = ?4 \
                 AND c.subscribed = 0 AND c.gone_at IS NULL \
             ORDER BY c.id"
        ))?;
        let rows = stmt.query_map(
            params![id.0, owner.as_str(), kind.as_str(), host],
            collection_row,
        )?;
        Ok(rows
            .map(|r| r.map(|c| c.public))
            .collect::<SqlResult<_>>()?)
    }

    /// Collection `id` if it belongs to an account of `owner` and is the
    /// mail server's (a calendar subscribed by address is not: it is never
    /// synced with, nor read through, the mail server's DAV routes) and is
    /// not gone (as if it were not here).
    pub fn dav_collection(
        &self,
        owner: &OwnerId,
        id: DavCollectionId,
    ) -> Result<Option<StoredCollection>> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT {COLLECTION_COLUMNS} FROM dav_collections c \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ?1 AND a.owner = ?2 AND c.subscribed = 0 AND c.gone_at IS NULL"
            ))?
            .query_row(params![id.0, owner.as_str()], collection_row)
            .optional()?)
    }

    /// Shows or hides collection `id` of `owner`. Returns whether it exists.
    pub fn set_dav_collection_shown(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
        shown: bool,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE dav_collections SET shown = ?3 WHERE id = ?1 AND subscribed = 0 \
             AND gone_at IS NULL AND account_id IN (SELECT id FROM accounts WHERE owner = ?2)",
            params![id.0, owner.as_str(), shown],
        )?;
        Ok(n > 0)
    }

    /// The stored members of collection `id` of `owner`: key → `ETag`.
    pub fn dav_item_etags(
        &self,
        owner: &OwnerId,
        id: DavCollectionId,
    ) -> Result<HashMap<String, Option<String>>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT i.href_key, i.etag FROM dav_items i \
             JOIN accounts a ON a.id = i.account_id \
             JOIN dav_collections c ON c.id = i.collection_id \
             WHERE i.collection_id = ?1 AND a.owner = ?2 AND c.gone_at IS NULL",
        )?;
        let rows = stmt.query_map(params![id.0, owner.as_str()], |r| {
            Ok((r.get::<String>(0)?, r.get::<Option<String>>(1)?))
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The cap already used up for collection `id` of account `account` of
    /// `owner` (so a sync stops before fetching), if any: collection first,
    /// then account, then owner.
    pub fn dav_cap_full(
        &self,
        owner: &OwnerId,
        account: AccountId,
        id: DavCollectionId,
        caps: DavCaps,
    ) -> Result<Option<DavStorageLimit>> {
        let (collection, account, owner) = usage(&self.conn, owner, account, id)?;
        Ok(if collection.full(caps.collection) {
            Some(DavStorageLimit::Collection)
        } else if account.full(caps.account) {
            Some(DavStorageLimit::Account)
        } else if owner.full(caps.owner) {
            Some(DavStorageLimit::Owner)
        } else {
            None
        })
    }

    /// Stores (adds or replaces) `items` in collection `id` of account
    /// `account` of `owner`, found on `host`, within `caps`: an item that
    /// would take the collection, the account or the owner over its cap is
    /// left out, and the cap reported. `None` when the collection is gone or
    /// the account points elsewhere now (checked in the transaction).
    pub fn store_dav_items(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        id: DavCollectionId,
        host: &str,
        items: &[NewItem<'_>],
        caps: DavCaps,
    ) -> Result<Option<ItemsStored>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if !collection_current(&tx, owner, account, id, host)? {
            return Ok(None);
        }
        let (mut in_collection, mut in_account, mut in_owner) = usage(&tx, owner, account, id)?;
        let mut done = ItemsStored::default();
        let at = now();
        // Address books keep their contacts index with the items, calendars
        // their events index.
        let kind = tx
            .prepare_cached("SELECT kind FROM dav_collections WHERE id = ?1")?
            .query_row([id.0], |r| r.get::<String>(0))?;
        let kind = DavKind::parse(&kind)
            .ok_or_else(|| crate::error::Error::Internal("unknown DAV kind".into()))?;
        // The stored sizes of the items already here, a few statements for
        // the whole batch (on PostgreSQL every statement is a round trip);
        // kept up to date below, so an item named twice is seen as replaced
        // the second time, as when each was looked up in turn.
        let mut sizes = stored_sizes(&tx, id, items)?;
        // The items to write, in order, with their counted size.
        let mut keep: Vec<(&NewItem<'_>, i64)> = Vec::with_capacity(items.len());
        for item in items {
            // The index was read before the store was asked; it must be the
            // collection's kind.
            match (kind, item.index) {
                (DavKind::Contacts, ItemIndex::Contact(_))
                | (DavKind::Calendar, ItemIndex::Events(_)) => {}
                _ => {
                    return Err(crate::error::Error::Internal(
                        "an item's index does not fit its collection".into(),
                    ))
                }
            }
            // An item is counted with its index rows
            // ([`crate::contacts::IndexRow::stored_bytes`],
            // [`crate::calendar::event::IndexRow::stored_bytes`]), so the
            // index never takes the store past the caps. An event item that
            // cannot be read is kept (byte for byte) without index rows.
            let accounted = item.raw.len() + item.index.stored_bytes_at(item.key);
            let size = i64::try_from(accounted).unwrap_or(i64::MAX);
            let old: Option<i64> = sizes.get(item.key).copied();
            let (items_delta, bytes_delta) = match old {
                Some(old) => (0, size - old),
                None => (1, size),
            };
            let next = (
                in_collection.plus(items_delta, bytes_delta),
                in_account.plus(items_delta, bytes_delta),
                in_owner.plus(items_delta, bytes_delta),
            );
            let over = if next.0.over(caps.collection) {
                Some(DavStorageLimit::Collection)
            } else if next.1.over(caps.account) {
                Some(DavStorageLimit::Account)
            } else if next.2.over(caps.owner) {
                Some(DavStorageLimit::Owner)
            } else {
                None
            };
            if let Some(limit) = over {
                done.limit.get_or_insert(limit);
                continue;
            }
            sizes.insert(item.key.to_owned(), size);
            keep.push((item, size));
            (in_collection, in_account, in_owner) = next;
            done.stored += 1;
        }
        // The rows' ids come back with the writes.
        let ids = write_items(&tx, id, account, at, &keep)?;
        // The index of each written item. Cards: all of them together, a few
        // statements for the batch (the same rows as one card at a time).
        let mut cards = Vec::new();
        for ((item, _), item_id) in keep.iter().zip(&ids) {
            match item.index {
                ItemIndex::Contact(row) => cards.push(super::contacts::CardIndex {
                    item: *item_id,
                    collection: id.0,
                    account: account.0,
                    href_key: item.key,
                    row,
                }),
                ItemIndex::Events(rows) => {
                    super::calendar::index_item(&tx, *item_id, id.0, account.0, rows)?;
                }
            }
        }
        super::contacts::index_items(&tx, &cards)?;
        tx.commit()?;
        Ok(Some(done))
    }

    /// Starts a full listing of collection `id`: a new mark, the stored token
    /// dropped. Returns the mark; `None` when the collection is gone or the
    /// account points elsewhere now.
    pub fn begin_dav_full_sync(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        id: DavCollectionId,
        host: &str,
    ) -> Result<Option<i64>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if !collection_current(&tx, owner, account, id, host)? {
            return Ok(None);
        }
        tx.execute(
            "UPDATE dav_collections SET sync_gen = sync_gen + 1, full_pending = 1, \
                 sync_token = NULL \
             WHERE id = ?1",
            [id.0],
        )?;
        let generation: i64 = tx.query_row(
            "SELECT sync_gen FROM dav_collections WHERE id = ?1",
            [id.0],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(Some(generation))
    }

    /// Ends a round of a sync of collection `id`: removes the gone members,
    /// marks the members a full listing listed, and stores the sync state
    /// ([`SyncState`]); a complete full listing also removes the stored
    /// items it never listed. Returns how many items were removed; `None`
    /// when the collection is gone or the account points elsewhere now
    /// (checked in the transaction).
    pub fn end_dav_round(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        id: DavCollectionId,
        host: &str,
        end: &SyncEnd<'_>,
    ) -> Result<Option<u32>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if !collection_current(&tx, owner, account, id, host)? {
            return Ok(None);
        }
        let mut removed = 0usize;
        if let Some(generation) = end.full_gen {
            let mut mark = tx.prepare_cached(
                "UPDATE dav_items SET seen_gen = ?3 WHERE collection_id = ?1 AND href_key = ?2",
            )?;
            for key in end.seen {
                mark.execute(params![id.0, key, generation])?;
            }
        }
        {
            let mut delete = tx.prepare_cached(
                "DELETE FROM dav_items WHERE collection_id = ?1 AND href_key = ?2",
            )?;
            for key in end.removed {
                removed += delete.execute(params![id.0, key])?;
            }
        }
        match end.state {
            SyncState::Keep => {}
            SyncState::Resume(token) => {
                tx.execute(
                    "UPDATE dav_collections SET sync_token = ?2 WHERE id = ?1",
                    params![id.0, token],
                )?;
            }
            SyncState::Complete { token, ctag } => {
                if let Some(generation) = end.full_gen {
                    removed += tx.execute(
                        "DELETE FROM dav_items WHERE collection_id = ?1 AND seen_gen < ?2",
                        params![id.0, generation],
                    )?;
                }
                tx.execute(
                    "UPDATE dav_collections SET sync_token = ?2, ctag = ?3, last_synced_at = ?4, \
                         full_pending = 0 \
                     WHERE id = ?1",
                    params![id.0, token, ctag, now()],
                )?;
            }
        }
        tx.commit()?;
        Ok(Some(u32::try_from(removed).unwrap_or(u32::MAX)))
    }

    /// A page of the items of collection `id` of `owner`, in id order: at
    /// most `paging.limit`, and no more once the page holds
    /// [`MAX_PAGE_BYTES`] (always at least one item).
    pub fn dav_items(
        &self,
        owner: &OwnerId,
        id: DavCollectionId,
        paging: Paging,
    ) -> Result<Vec<DavItem>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT i.id, i.collection_id, i.href, i.etag, i.last_seen, i.raw FROM dav_items i \
             JOIN accounts a ON a.id = i.account_id \
             JOIN dav_collections c ON c.id = i.collection_id \
             WHERE i.collection_id = ?1 AND a.owner = ?2 AND c.gone_at IS NULL \
             ORDER BY i.id LIMIT ?3 OFFSET ?4",
        )?;
        let mut items = Vec::new();
        let mut bytes = 0usize;
        stmt.query_until(
            params![id.0, owner.as_str(), paging.limit, paging.offset],
            |r| {
                if !items.is_empty() && bytes >= MAX_PAGE_BYTES {
                    return Ok(ControlFlow::Break(()));
                }
                let item = DavItem {
                    id: DavItemId(r.get(0)?),
                    collection: DavCollectionId(r.get(1)?),
                    href: r.get(2)?,
                    etag: r.get(3)?,
                    last_seen: r.get(4)?,
                    raw: r.get(5)?,
                };
                bytes = bytes.saturating_add(item.raw.len());
                items.push(item);
                Ok(ControlFlow::Continue(()))
            },
        )?;
        Ok(items)
    }

    /// Makes gone collection `id` gone since `at` (tests: its 30 days run
    /// out without waiting).
    #[cfg(test)]
    pub(crate) fn set_gone_at(&mut self, id: DavCollectionId, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE dav_collections SET gone_at = ?2 WHERE id = ?1 AND gone_at IS NOT NULL",
            params![id.0, at],
        )?;
        Ok(())
    }

    /// When collection `id` went, if it is gone; `None` when it is listed;
    /// `Err` when there is no such row (tests).
    #[cfg(test)]
    pub(crate) fn gone_at(&self, id: DavCollectionId) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT gone_at FROM dav_collections WHERE id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// Rows in the DAV tables for account `id` (tests check the clean-up).
    #[cfg(test)]
    pub fn dav_rows(&self, id: AccountId) -> Result<(i64, i64)> {
        Ok((
            self.conn.query_row(
                "SELECT COUNT(*) FROM dav_collections WHERE account_id = ?1",
                [id.0],
                |r| r.get(0),
            )?,
            self.conn.query_row(
                "SELECT COUNT(*) FROM dav_items WHERE account_id = ?1",
                [id.0],
                |r| r.get(0),
            )?,
        ))
    }

    /// Every collection's running totals next to its items counted (tests
    /// check they agree): `(id, (item_count, item_bytes), (COUNT, SUM))`.
    #[cfg(test)]
    pub fn dav_totals(&self) -> Result<Vec<CollectionTotals>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.item_count, c.item_bytes, \
                 (SELECT COUNT(*) FROM dav_items i WHERE i.collection_id = c.id), \
                 (SELECT COALESCE(SUM(size), 0) FROM dav_items i WHERE i.collection_id = c.id) \
             FROM dav_collections c ORDER BY c.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?), (r.get(3)?, r.get(4)?)))
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }
}

/// A row of [`Store::dav_totals`]: `(id, (item_count, item_bytes), (COUNT, SUM))`.
#[cfg(test)]
pub type CollectionTotals = (i64, (i64, i64), (i64, i64));

/// Deletes every DAV row of account `id` (inside the caller's transaction),
/// with its contacts index and its Recently Written To (which belong to the
/// mail host too): the account is removed, or now points at another mail
/// host.
///
/// Calendars subscribed by address are WeMailIt's own, not the mail host's:
/// when the account only points at another host (`moved_to`), they stay,
/// with their events, and move to it; they go only with the account.
pub(super) fn delete_account_dav(tx: &Conn, id: AccountId, moved_to: Option<&str>) -> Result<()> {
    if let Some(host) = moved_to {
        tx.execute(
            "UPDATE dav_collections SET host = ?2 WHERE account_id = ?1 AND subscribed <> 0",
            params![id.0, host],
        )?;
    }
    // Every collection of the account but the subscriptions kept.
    let dropped = if moved_to.is_some() {
        "(SELECT id FROM dav_collections WHERE account_id = ?1 AND subscribed = 0)"
    } else {
        "(SELECT id FROM dav_collections WHERE account_id = ?1)"
    };
    tx.execute(
        &format!(
            "DELETE FROM calendar_reminders WHERE event_id IN \
                 (SELECT id FROM calendar_events WHERE collection_id IN {dropped})"
        ),
        [id.0],
    )?;
    tx.execute(
        &format!("DELETE FROM calendar_events WHERE collection_id IN {dropped}"),
        [id.0],
    )?;
    tx.execute("DELETE FROM calendar_deleted WHERE account_id = ?1", [id.0])?;
    tx.execute("DELETE FROM contact_emails WHERE account_id = ?1", [id.0])?;
    tx.execute(
        "DELETE FROM contact_members WHERE item_id IN \
             (SELECT item_id FROM contact_index WHERE account_id = ?1)",
        [id.0],
    )?;
    tx.execute("DELETE FROM contact_index WHERE account_id = ?1", [id.0])?;
    tx.execute(
        &format!("DELETE FROM dav_items WHERE collection_id IN {dropped}"),
        [id.0],
    )?;
    tx.execute(
        &format!("DELETE FROM calendar_subscriptions WHERE collection_id IN {dropped}"),
        [id.0],
    )?;
    tx.execute(
        &format!("DELETE FROM dav_collections WHERE id IN {dropped}"),
        [id.0],
    )?;
    tx.execute(
        "DELETE FROM recent_recipients WHERE account_id = ?1",
        [id.0],
    )?;
    tx.execute("DELETE FROM contact_deleted WHERE account_id = ?1", [id.0])?;
    tx.execute(
        "DELETE FROM contact_list_undo WHERE account_id = ?1",
        [id.0],
    )?;
    Ok(())
}
