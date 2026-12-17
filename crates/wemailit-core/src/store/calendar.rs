//! The calendar index and the "asked once" mark (migration 10,
//! [`crate::calendar`]).
//!
//! Every query takes the owner and the accounts the caller's scope sees,
//! each with the mail host it points at now ([`Visible`]): a row is used
//! only when its account belongs to the owner, is one of those accounts,
//! and its calendar was found on that host. So another owner's event, one
//! of an account the scope does not see, and one left from an earlier host
//! are all "not found".
//!
//! Ranges and details read the index only (`calendar_events`), never a
//! stored item.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use wemailit_sql::{params, params_from_iter, Conn, OptionalExt, Value};

use super::SqlResult;

use super::calendar_subscriptions::subscription_info;
use super::contacts::visible_clause;
use super::{now, Store, Visible};
use crate::calendar::event::IndexRow;
use crate::calendar::{color_index, Calendar};
use crate::contacts::book_name;
use crate::error::Result;
use crate::model::{AccountId, CalendarEventId, DavCollectionId};
use crate::owner::OwnerId;

/// The consent kind of calendars in `dav_consent`.
const CALENDARS: &str = "calendar";

/// A row of a range.
#[derive(Debug, Clone)]
pub(crate) struct RangeRow {
    pub id: CalendarEventId,
    pub calendar: DavCollectionId,
    pub account: AccountId,
    pub read_only: bool,
    pub data: String,
}

/// The rows of a range ([`Store::calendar_range`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct RangeRows {
    pub rows: Vec<RangeRow>,
    /// Some were left out (a calendar's share of rows or bytes).
    pub truncated: bool,
}

/// An index row a search reads ([`Store::calendar_search_scan`]).
#[derive(Debug, Clone)]
pub(crate) struct SearchRow {
    pub id: CalendarEventId,
    /// Its stored item (a series and its changed occurrences share it).
    pub item: i64,
    pub calendar: DavCollectionId,
    pub account: AccountId,
    pub read_only: bool,
    pub data: String,
    pub details: String,
}

/// Which batch of a search to read ([`Store::calendar_search_batch`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct EventSearchPage {
    /// The window: spans overlapping `[from, to)`.
    pub from: i64,
    pub to: i64,
    /// Rows with a higher id than this (the cursor).
    pub after: i64,
    /// Rows with an id at most this; `None` on the first batch.
    pub upper: Option<i64>,
    /// Most rows of this batch.
    pub limit: usize,
    /// Most bytes of text of this batch.
    pub max_bytes: usize,
}

/// One batch of a search.
#[derive(Debug, Clone)]
pub(crate) struct SearchBatch {
    pub rows: Vec<SearchRow>,
    /// Rows the database gave (one more than `rows` when `cut`): fewer than
    /// the limit means the last batch.
    pub read: usize,
    /// The search's upper id bound.
    pub upper: i64,
    /// The byte cap left a row out.
    pub cut: bool,
}

/// An event row with what its details need.
#[derive(Debug, Clone)]
pub(crate) struct EventRow {
    pub id: CalendarEventId,
    pub calendar: DavCollectionId,
    pub account: AccountId,
    pub calendar_name: String,
    pub read_only: bool,
    pub data: String,
    pub details: String,
    /// The stored version of its item (`ETag`).
    pub etag: Option<String>,
}

/// The SQL condition of an event calendar: it says it holds events, or
/// says nothing about its components. Component names compare without
/// regard to ASCII case on both back ends: `upper` folds ASCII letters only
/// (SQLite; PostgreSQL on the store's `COLLATE "C"` text), and SQLite's
/// `LIKE` would ignore ASCII case anyway where PostgreSQL's does not.
///
/// A removed subscription (`subscribed` 2, kept under Recently Deleted) is
/// not one: its events are neither shown nor found until it is put back.
/// Nor is a calendar the mail server no longer lists (`gone_at`, kept 30
/// days, [`crate::dav::GONE_KEEP_SECS`]): it and its events are hidden from
/// every reader that uses this condition (calendar lists, ranges, details,
/// search, reminders, export, writes, meetings, busy times) until it is
/// listed again.
pub(super) const EVENT_CALENDAR: &str = "c.kind = 'calendar' AND c.subscribed <> 2 \
     AND c.gone_at IS NULL \
     AND (c.components = '' OR upper(',' || c.components || ',') LIKE '%,VEVENT,%')";

/// Writes the index rows of stored item `item` (inside the caller's
/// transaction), replacing the ones it had: a row whose key
/// ([`IndexRow::key`], the event's UID and RECURRENCE-ID) it had already is
/// updated in place and keeps its id; rows whose event is gone are removed.
pub(super) fn index_item(
    tx: &Conn,
    item: i64,
    collection: i64,
    account: i64,
    rows: &[IndexRow],
) -> Result<()> {
    let existing: HashMap<String, i64> = {
        let mut stmt =
            tx.prepare_cached("SELECT event_key, id FROM calendar_events WHERE item_id = ?1")?;
        let found = stmt.query_map([item], |r| Ok((r.get::<String>(0)?, r.get(1)?)))?;
        found.collect::<SqlResult<_>>()?
    };
    let mut kept: HashSet<i64> = HashSet::new();
    let mut update = tx.prepare_cached(
        "UPDATE calendar_events SET collection_id = ?2, account_id = ?3, span_start = ?4, \
             span_end = ?5, data = ?6, details = ?7 \
         WHERE id = ?1",
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO calendar_events (item_id, collection_id, account_id, span_start, span_end, \
             data, details, event_key) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for row in rows {
        // The parser replaces U+0000 already (`calendar::ical::parse`); this
        // is the store's own guard for the `\u0000` escape, which PostgreSQL
        // refuses when it reads `data` as `jsonb` (`sql::json_has_key`).
        let data = crate::nul_text::clean_json(&row.data);
        let details = crate::nul_text::clean_json(&row.details);
        let (data, details) = (data.as_ref(), details.as_ref());
        match existing.get(&row.key) {
            Some(id) if kept.insert(*id) => {
                update.execute(params![
                    id,
                    collection,
                    account,
                    row.span_start,
                    row.span_end,
                    data,
                    details
                ])?;
            }
            _ => {
                insert.execute(params![
                    item,
                    collection,
                    account,
                    row.span_start,
                    row.span_end,
                    data,
                    details,
                    row.key
                ])?;
            }
        }
    }
    let mut delete = tx.prepare_cached("DELETE FROM calendar_events WHERE id = ?1")?;
    for id in existing.values().filter(|id| !kept.contains(id)) {
        delete.execute([id])?;
    }
    Ok(())
}

/// The fair share of rows of each calendar: each gets an equal part of
/// `limit`, and what a calendar does not need is shared by the others
/// (smallest first). `counts` are the rows each calendar has in the range.
pub(crate) fn fair_shares(counts: &[(i64, usize)], limit: usize) -> Vec<(i64, usize)> {
    let mut order: Vec<(i64, usize)> = counts.to_vec();
    order.sort_by_key(|(id, n)| (*n, *id));
    let mut left = limit;
    let k = order.len();
    order
        .into_iter()
        .enumerate()
        .map(|(i, (id, n))| {
            let share = left / (k - i).max(1);
            let take = n.min(share);
            left -= take;
            (id, take)
        })
        .collect()
}

impl Store {
    /// Index rows stored, of every owner (tests).
    #[cfg(test)]
    pub(crate) fn count_calendar_events_for_tests(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM calendar_events", [], |r| r.get(0))?)
    }

    /// Whether `owner` has asked for calendars once.
    pub(crate) fn calendars_asked(&self, owner: &OwnerId) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM dav_consent WHERE owner = ?1 AND kind = ?2")?
            .query_row(params![owner.as_str(), CALENDARS], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Remembers that `owner` asked for calendars.
    pub(crate) fn set_calendars_asked(&mut self, owner: &OwnerId) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dav_consent (owner, kind, at) VALUES (?1, ?2, ?3) \
             ON CONFLICT DO NOTHING",
            params![owner.as_str(), CALENDARS, now()],
        )?;
        Ok(())
    }

    /// The event calendars of account `id` of `owner` on `host`, in the
    /// order found, hidden ones too.
    pub(crate) fn calendars(
        &self,
        owner: &OwnerId,
        id: AccountId,
        host: &str,
    ) -> Result<Vec<Calendar>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT c.id, c.display_name, c.href, c.color, c.read_only, c.shown, \
                 c.last_synced_at, \
                 (SELECT COUNT(DISTINCT e.item_id) FROM calendar_events e \
                   WHERE e.collection_id = c.id), \
                 s.feed_host, s.refresh_secs, s.fetched_at, s.failing_since, s.problem, \
                 s.left_out \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             LEFT JOIN calendar_subscriptions s ON s.collection_id = c.id \
             WHERE c.account_id = ?1 AND a.owner = ?2 AND c.host = ?3 AND {EVENT_CALENDAR} \
             ORDER BY c.id"
        ))?;
        let rows = stmt.query_map(params![id.0, owner.as_str(), host], |r| {
            Ok((
                (
                    DavCollectionId(r.get(0)?),
                    r.get::<Option<String>>(1)?,
                    r.get::<String>(2)?,
                    r.get::<Option<String>>(3)?,
                    r.get::<bool>(4)?,
                    r.get::<bool>(5)?,
                    r.get::<Option<i64>>(6)?,
                    r.get::<i64>(7)?,
                ),
                subscription_info(
                    r.get::<Option<String>>(8)?,
                    r.get::<Option<i64>>(9)?,
                    r.get::<Option<i64>>(10)?,
                    r.get::<Option<i64>>(11)?,
                    r.get::<Option<String>>(12)?.as_deref(),
                    r.get::<Option<i64>>(13)?,
                ),
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let ((cal, name, href, color, read_only, shown, last_synced_at, events), subscription) =
                row?;
            // Without a server colour, the calendar's id picks one: it
            // never shifts when another calendar comes or goes.
            let fallback = usize::try_from(cal.0.rem_euclid(6)).unwrap_or(0);
            out.push(Calendar {
                id: cal,
                account: id,
                name: book_name(name.as_deref(), &href),
                color_index: color_index(color.as_deref(), fallback),
                server_color: color.as_deref().and_then(crate::calendar::normal_color),
                read_only,
                shown,
                events: u32::try_from(events).unwrap_or(u32::MAX),
                last_synced_at,
                subscription,
            });
        }
        Ok(out)
    }

    /// Calendar `id` of `owner` if it is an event calendar of one of the
    /// `visible` accounts on its current host.
    pub(crate) fn visible_calendar(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavCollectionId,
    ) -> Result<Option<AccountId>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT c.account_id FROM dav_collections c \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ? AND a.owner = ? AND {EVENT_CALENDAR} AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| Ok(AccountId(r.get(0)?)))
            .optional()?)
    }

    /// Events of account `id` of `owner` on `host` (each series once), and
    /// when its calendars were last brought up to date (the latest).
    pub(crate) fn account_calendar_totals(
        &self,
        owner: &OwnerId,
        id: AccountId,
        host: &str,
    ) -> Result<(u32, Option<i64>)> {
        let (n, last): (i64, Option<i64>) = self
            .conn
            .prepare_cached(&format!(
                "SELECT \
                     (SELECT COUNT(DISTINCT e.item_id) FROM calendar_events e \
                       JOIN dav_collections c ON c.id = e.collection_id \
                       JOIN accounts a ON a.id = c.account_id \
                       WHERE c.account_id = ?1 AND a.owner = ?2 AND c.host = ?3 \
                           AND {EVENT_CALENDAR}), \
                     (SELECT MAX(c.last_synced_at) FROM dav_collections c \
                       JOIN accounts a ON a.id = c.account_id \
                       WHERE c.account_id = ?1 AND a.owner = ?2 AND c.host = ?3 \
                           AND {EVENT_CALENDAR})"
            ))?
            .query_row(params![id.0, owner.as_str(), host], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        Ok((u32::try_from(n).unwrap_or(u32::MAX), last))
    }

    /// The index rows of shown event calendars of the `visible` accounts of
    /// `owner` whose span overlaps `[from, to)`: at most `max_rows` rows and
    /// about `max_bytes` of their `data`, shared fairly between the
    /// calendars ([`fair_shares`]: one calendar cannot crowd out the
    /// others). `truncated` when something was left out. Read in the
    /// caller's one snapshot ([`Store::read`]).
    pub(crate) fn calendar_range(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        from: i64,
        to: i64,
        max_rows: usize,
        max_bytes: usize,
    ) -> Result<RangeRows> {
        // Each shown calendar's rows in the range (owner, account, host
        // and shown checked here once).
        let mut values = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(from),
            Value::Integer(to),
        ];
        let clause = visible_clause("c", visible, &mut values);
        let counts: Vec<(i64, usize)> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT e.collection_id, COUNT(*) \
                 FROM calendar_events e \
                 JOIN dav_collections c ON c.id = e.collection_id \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE a.owner = ? AND e.span_end > ? AND e.span_start < ? \
                     AND c.shown = 1 AND {EVENT_CALENDAR} AND {clause} \
                 GROUP BY e.collection_id ORDER BY e.collection_id"
            ))?;
            let rows = stmt.query_map(params_from_iter(values), |r| {
                Ok((r.get::<i64>(0)?, r.get::<i64>(1)?))
            })?;
            rows.map(|r| r.map(|(id, n)| (id, usize::try_from(n).unwrap_or(usize::MAX))))
                .collect::<SqlResult<_>>()?
        };
        let shares = fair_shares(&counts, max_rows);
        let mut truncated = shares
            .iter()
            .any(|(id, take)| counts.iter().any(|(c, n)| c == id && take < n));
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.id, e.account_id, c.read_only, e.data \
             FROM calendar_events e JOIN dav_collections c ON c.id = e.collection_id \
             WHERE e.collection_id = ?1 AND e.span_end > ?2 AND e.span_start < ?3 \
             ORDER BY e.span_start, e.id LIMIT ?4",
        )?;
        let mut out = Vec::new();
        let mut bytes_left = max_bytes;
        // Smallest share first, so what one leaves of the bytes goes to the
        // next.
        for (i, (calendar, take)) in shares.iter().enumerate() {
            let byte_share = bytes_left / (shares.len() - i).max(1);
            let mut used = 0usize;
            stmt.query_until(
                params![calendar, from, to, i64::try_from(*take).unwrap_or(i64::MAX)],
                |r| {
                    let data: String = r.get(3)?;
                    if used.saturating_add(data.len()) > byte_share {
                        truncated = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    used += data.len();
                    out.push(RangeRow {
                        id: CalendarEventId(r.get(0)?),
                        calendar: DavCollectionId(*calendar),
                        account: AccountId(r.get(1)?),
                        read_only: r.get(2)?,
                        data,
                    });
                    Ok(ControlFlow::Continue(()))
                },
            )?;
            bytes_left = bytes_left.saturating_sub(used);
        }
        Ok(RangeRows {
            rows: out,
            truncated,
        })
    }

    /// Reads one batch of a search ([`crate::calendar::search`]): the index
    /// rows of the shown event calendars of the `visible` accounts of
    /// `owner` whose span overlaps the window, with an id above
    /// `page.after` and at most `page.upper`, in id order (a keyset cursor:
    /// the same order on both back ends), at most `page.limit` rows and
    /// `page.max_bytes` of their text (a row that would pass it is left
    /// out, and `cut` is set). On the first batch (`upper` `None`) the
    /// highest event id now stored becomes the search's upper bound, so a
    /// row stored again under a new id while the search runs is never read
    /// twice. Short: the caller matches the rows after the reader is given
    /// back.
    pub(crate) fn calendar_search_batch(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        page: &EventSearchPage,
    ) -> Result<SearchBatch> {
        let upper = match page.upper {
            Some(upper) => upper,
            None => self.conn.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM calendar_events",
                params![],
                |r| r.get::<i64>(0),
            )?,
        };
        let mut values = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(page.from),
            Value::Integer(page.to),
        ];
        let clause = visible_clause("c", visible, &mut values);
        values.push(Value::Integer(page.after));
        values.push(Value::Integer(upper));
        values.push(Value::Integer(
            i64::try_from(page.limit).unwrap_or(i64::MAX),
        ));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.id, e.item_id, e.collection_id, e.account_id, c.read_only, e.data, \
                 e.details \
             FROM calendar_events e \
             JOIN dav_collections c ON c.id = e.collection_id \
             JOIN accounts a ON a.id = c.account_id \
             WHERE a.owner = ? AND e.span_end > ? AND e.span_start < ? \
                 AND c.shown = 1 AND {EVENT_CALENDAR} AND {clause} \
                 AND e.id > ? AND e.id <= ? \
             ORDER BY e.id LIMIT ?"
        ))?;
        let mut out = SearchBatch {
            rows: Vec::new(),
            read: 0,
            upper,
            cut: false,
        };
        let mut bytes = 0usize;
        stmt.query_until(params_from_iter(values), |r| {
            out.read += 1;
            let data: String = r.get(5)?;
            let details: String = r.get(6)?;
            let size = data.len().saturating_add(details.len());
            if bytes.saturating_add(size) > page.max_bytes {
                out.cut = true;
                return Ok(ControlFlow::Break(()));
            }
            bytes += size;
            out.rows.push(SearchRow {
                id: CalendarEventId(r.get(0)?),
                item: r.get(1)?,
                calendar: DavCollectionId(r.get(2)?),
                account: AccountId(r.get(3)?),
                read_only: r.get(4)?,
                data,
                details,
            });
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(out)
    }

    /// Shows or hides calendar `id` of `owner` (an event calendar of one of
    /// the `visible` accounts). Hiding drops its stored items and its sync
    /// state (a hidden calendar is never downloaded); showing it again makes
    /// the next calendar sync fetch it whole. Returns whether it was shown
    /// before, `None` when there is no such calendar.
    pub(crate) fn set_calendar_shown(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavCollectionId,
        shown: bool,
    ) -> Result<Option<bool>> {
        let tx = super::sql::write_tx(&self.conn)?;
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let found: Option<(bool, i64)> = tx
            .prepare(&format!(
                "SELECT c.shown, c.subscribed FROM dav_collections c \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ? AND a.owner = ? AND {EVENT_CALENDAR} AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((before, subscribed)) = found else {
            return Ok(None);
        };
        tx.execute(
            "UPDATE dav_collections SET shown = ?2 WHERE id = ?1",
            params![id.0, shown],
        )?;
        // A calendar subscribed by address keeps its events while hidden:
        // they are WeMailIt's only copy of what the site gave.
        if subscribed != 0 {
            tx.commit()?;
            return Ok(Some(before));
        }
        if !shown {
            tx.execute("DELETE FROM dav_items WHERE collection_id = ?1", [id.0])?;
        }
        if !shown || !before {
            tx.execute(
                "UPDATE dav_collections SET sync_token = NULL, ctag = NULL, full_pending = 0, \
                     last_synced_at = NULL \
                 WHERE id = ?1",
                [id.0],
            )?;
        }
        tx.commit()?;
        Ok(Some(before))
    }

    /// Event `id` of `owner` in a shown event calendar of one of the
    /// `visible` accounts (an event of a hidden calendar is not found).
    pub(crate) fn calendar_event(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: CalendarEventId,
    ) -> Result<Option<EventRow>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT e.id, e.collection_id, e.account_id, c.display_name, c.href, \
                     c.read_only, e.data, e.details, d.etag \
                 FROM calendar_events e \
                 JOIN dav_items d ON d.id = e.item_id \
                 JOIN dav_collections c ON c.id = e.collection_id \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE e.id = ? AND a.owner = ? AND c.shown = 1 AND {EVENT_CALENDAR} \
                     AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| {
                let name: Option<String> = r.get(3)?;
                let href: String = r.get(4)?;
                Ok(EventRow {
                    id: CalendarEventId(r.get(0)?),
                    calendar: DavCollectionId(r.get(1)?),
                    account: AccountId(r.get(2)?),
                    calendar_name: book_name(name.as_deref(), &href),
                    read_only: r.get(5)?,
                    data: r.get(6)?,
                    details: r.get(7)?,
                    etag: r.get(8)?,
                })
            })
            .optional()?)
    }
}

/// The `meta` key set by a migration that changed the calendar index: the
/// stored items are indexed again when the store opens
/// ([`Store::reindex_calendar`]).
pub(super) const REINDEX_KEY: &str = "calendar_reindex";
/// How long indexing the stored events again may take when the store
/// opens; the items not reached by then are dropped and fetched again.
pub(super) const REINDEX_TIME: std::time::Duration = std::time::Duration::from_secs(120);
/// Most stored items read for one step of indexing again.
const REINDEX_BATCH: i64 = 100;
/// Most bytes of stored items read for one step.
const REINDEX_BATCH_BYTES: usize = 8 * 1024 * 1024;

/// A stored calendar item read for indexing again.
struct StoredItem {
    id: i64,
    collection: i64,
    account: i64,
    raw: Vec<u8>,
}

impl Store {
    /// Indexes every stored calendar item again from its stored text, once,
    /// after a migration asked for it ([`REINDEX_KEY`]), as
    /// [`Store::reindex_contacts`] does for cards: rows keep their ids (by
    /// their event key), so reminder states and open views stay; each step's
    /// items are read ([`crate::calendar::event::index_rows_guarded`]:
    /// capped, a panic makes an item unreadable) before its write
    /// transaction opens; each item's size is counted again with its new
    /// rows. Past `budget`, the items not reached are dropped and their
    /// calendars' sync state reset, so the next sync fetches them again.
    pub(super) fn reindex_calendar(&mut self, budget: std::time::Duration) -> Result<()> {
        let pending: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
            [REINDEX_KEY],
            |r| r.get(0),
        )?;
        if !pending {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let mut after = 0i64;
        let mut done = 0u64;
        loop {
            if started.elapsed() >= budget {
                let tx = super::sql::write_tx(&self.conn)?;
                tx.execute(
                    "UPDATE dav_collections \
                        SET sync_token = NULL, ctag = NULL, full_pending = 0, \
                            last_synced_at = NULL \
                      WHERE id IN (SELECT DISTINCT d.collection_id FROM dav_items d \
                          JOIN dav_collections c ON c.id = d.collection_id \
                          WHERE c.kind = 'calendar' AND d.id > ?1)",
                    [after],
                )?;
                let dropped = tx.execute(
                    "DELETE FROM dav_items WHERE id > ?1 AND collection_id IN \
                         (SELECT id FROM dav_collections WHERE kind = 'calendar')",
                    [after],
                )?;
                tx.commit()?;
                tracing::warn!(
                    indexed = done,
                    dropped,
                    "indexing the stored events again took too long; the rest are fetched again"
                );
                break;
            }
            let batch = self.calendar_reindex_batch(after)?;
            let Some(last) = batch.last().map(|b| b.id) else {
                break;
            };
            // Read outside the write transaction.
            let rows: Vec<Vec<IndexRow>> = batch
                .iter()
                .map(|b| crate::calendar::event::index_rows_guarded(&b.raw).unwrap_or_default())
                .collect();
            let tx = super::sql::write_tx(&self.conn)?;
            for (b, rows) in batch.iter().zip(&rows) {
                index_item(&tx, b.id, b.collection, b.account, rows)?;
                let size = b.raw.len() + rows.iter().map(IndexRow::stored_bytes).sum::<usize>();
                tx.prepare_cached("UPDATE dav_items SET size = ?2 WHERE id = ?1")?
                    .execute(params![b.id, i64::try_from(size).unwrap_or(i64::MAX)])?;
            }
            tx.commit()?;
            done += u64::try_from(batch.len()).unwrap_or(0);
            after = last;
        }
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [REINDEX_KEY])?;
        if done > 0 {
            tracing::info!(items = done, "indexed the stored events again");
        }
        Ok(())
    }

    /// The next stored calendar items after item `after`, in id order,
    /// within [`REINDEX_BATCH`] and [`REINDEX_BATCH_BYTES`] (always at least
    /// one).
    fn calendar_reindex_batch(&self, after: i64) -> Result<Vec<StoredItem>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.id, d.collection_id, d.account_id, d.raw FROM dav_items d \
             JOIN dav_collections c ON c.id = d.collection_id \
             WHERE c.kind = 'calendar' AND d.id > ?1 ORDER BY d.id LIMIT ?2",
        )?;
        let mut out: Vec<StoredItem> = Vec::new();
        let mut bytes = 0usize;
        stmt.query_until(params![after, REINDEX_BATCH], |r| {
            let item = StoredItem {
                id: r.get(0)?,
                collection: r.get(1)?,
                account: r.get(2)?,
                raw: r.get(3)?,
            };
            bytes = bytes.saturating_add(item.raw.len());
            out.push(item);
            Ok(if bytes >= REINDEX_BATCH_BYTES {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        })?;
        Ok(out)
    }

    /// The events of `owner` with key `event_key` (an invitation's `UID`
    /// and `RECURRENCE-ID`) in the account's own event calendars (never one
    /// shared with it, never another account's) of the `visible` accounts:
    /// at most `limit`, writable calendars first, then oldest first (the
    /// same pick every time). Hidden calendars keep no events, so they are
    /// looked for on the server instead.
    pub(crate) fn calendar_events_with_key(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        account: AccountId,
        event_key: &str,
        limit: usize,
    ) -> Result<Vec<CalendarEventId>> {
        let mut values = vec![
            Value::Text(event_key.to_owned()),
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(account.0),
        ];
        let clause = visible_clause("c", visible, &mut values);
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.id FROM calendar_events e \
             JOIN dav_collections c ON c.id = e.collection_id \
             JOIN accounts a ON a.id = c.account_id \
             WHERE e.event_key = ? AND a.owner = ? AND c.account_id = ? AND c.shown = 1 \
                 AND c.shared = 0 AND {EVENT_CALENDAR} AND {clause} \
             ORDER BY c.read_only, e.id LIMIT ?"
        ))?;
        let found = stmt.query_map(params_from_iter(values), |r| Ok(CalendarEventId(r.get(0)?)))?;
        Ok(found.collect::<SqlResult<_>>()?)
    }

    /// The account's own event calendars (not shared with it), hidden ones
    /// too, of `owner` in the `visible` accounts: each with whether it is
    /// shown; writable first, then by id, at most `limit`.
    pub(crate) fn own_event_calendars(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        account: AccountId,
        limit: usize,
    ) -> Result<Vec<(crate::store::WritableCalendar, bool)>> {
        let mut values = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(account.0),
        ];
        let clause = visible_clause("c", visible, &mut values);
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT c.id, c.account_id, c.host, c.href, c.display_name, c.read_only, \
                 c.shared, c.shown \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             WHERE a.owner = ? AND c.account_id = ? AND c.shared = 0 AND {EVENT_CALENDAR} \
                 AND {clause} \
             ORDER BY c.read_only, c.id LIMIT ?"
        ))?;
        let found = stmt.query_map(params_from_iter(values), |r| {
            Ok((super::calendar_write::calendar_of(r, 0)?, r.get::<bool>(7)?))
        })?;
        Ok(found.collect::<SqlResult<_>>()?)
    }

    /// The items under Recently Deleted of `owner`'s account `account` that
    /// hold the text `needle` (an invitation's `UID` line): at most `limit`,
    /// newest first.
    pub(crate) fn deleted_events_holding(
        &self,
        owner: &OwnerId,
        account: AccountId,
        needle: &[u8],
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT d.raw FROM calendar_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE d.account_id = ?1 AND a.owner = ?2 AND {} \
             ORDER BY d.deleted_at DESC, d.id DESC LIMIT ?4",
            super::sql::bytes_contain(&self.conn, "d.raw", "?3")
        ))?;
        let found = stmt.query_map(
            params![
                account.0,
                owner.as_str(),
                needle,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |r| r.get::<Vec<u8>>(0),
        )?;
        Ok(found.collect::<SqlResult<_>>()?)
    }
}

#[cfg(test)]
mod fair_share_tests {
    use super::fair_shares;

    #[test]
    fn one_calendar_cannot_crowd_out_the_others() {
        // A busy calendar gets what the small ones leave.
        let got = fair_shares(&[(1, 50_000), (2, 10), (3, 300)], 1_000);
        assert_eq!(got, vec![(2, 10), (3, 300), (1, 690)]);
        // All busy: equal parts, the rest of the division to the last.
        let got = fair_shares(&[(1, 5_000), (2, 5_000), (3, 5_000)], 1_000);
        let total: usize = got.iter().map(|(_, n)| n).sum();
        assert!(total <= 1_000);
        assert!(got.iter().all(|(_, n)| (333..=334).contains(n)));
        // Everything fits: nothing is cut.
        assert_eq!(fair_shares(&[(4, 3), (5, 2)], 1_000), vec![(5, 2), (4, 3)]);
        assert_eq!(fair_shares(&[], 10).len(), 0);
    }
}
