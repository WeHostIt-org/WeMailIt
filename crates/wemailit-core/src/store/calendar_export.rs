//! What exporting a calendar reads ([`crate::calendar::export`]): the
//! calendar, owner-scoped like every calendar query (another owner's, one of
//! an account the scope does not see and one left from an earlier host are
//! "not found"), the index rows of a date range and the stored items. Only
//! reads; Recently Deleted (`calendar_deleted`) is never read.
//!
//! Everything is read in small pages by id (calendar export review M1): on
//! PostgreSQL a query is read through a cursor 256 rows at a time, so one
//! query over the stored items could hold a whole calendar (up to 256 MB)
//! before the file's 16 MB check; a page holds at most
//! [`EXPORT_PAGE_ITEMS`](crate::calendar::export::EXPORT_PAGE_ITEMS) items
//! (each at most 2 MB) on either store.

use wemailit_sql::{params, params_from_iter, OptionalExt, Value};

use super::calendar::EVENT_CALENDAR;
use super::contacts::visible_clause;
use super::{Store, Visible, WritableCalendar};

/// The pages below read only a calendar that is not gone
/// ([`crate::dav::GONE_KEEP_SECS`]): one the mail server stops listing while
/// an export runs gives nothing more from then on.
const NOT_GONE_ROW: &str =
    "EXISTS (SELECT 1 FROM dav_collections c WHERE c.id = e.collection_id AND c.gone_at IS NULL)";
/// [`NOT_GONE_ROW`] for a stored item.
const NOT_GONE_ITEM: &str =
    "EXISTS (SELECT 1 FROM dav_collections c WHERE c.id = d.collection_id AND c.gone_at IS NULL)";
use crate::contacts::book_name;
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;

/// A calendar to export: what is known of it, and whether it is a
/// subscription (never exported, D2).
#[derive(Debug, Clone)]
pub(crate) struct ExportCalendar {
    pub calendar: WritableCalendar,
    pub subscribed: bool,
}

/// Index rows whose series has more days than the index keeps (`"ru":true`
/// in the row's JSON, which a summary cannot hold unescaped): their span is
/// their first occurrence only, so they are read whatever their span's end.
const RULE_CUT: &str = "%\"ru\":true%";

impl Store {
    /// Shown event calendar `id` of `owner` in the `visible` accounts (a
    /// hidden one holds nothing and is "not found", as for every calendar
    /// action), with whether it is a subscription.
    pub(crate) fn export_calendar_of(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavCollectionId,
    ) -> Result<Option<ExportCalendar>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT c.id, c.account_id, c.host, c.href, c.display_name, c.read_only, \
                     c.shared, c.subscribed \
                 FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ? AND a.owner = ? AND c.shown = 1 AND {EVENT_CALENDAR} \
                     AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| {
                let name: Option<String> = r.get(4)?;
                let href: String = r.get(3)?;
                Ok(ExportCalendar {
                    calendar: WritableCalendar {
                        id: DavCollectionId(r.get(0)?),
                        account: AccountId(r.get(1)?),
                        host: r.get(2)?,
                        name: book_name(name.as_deref(), &href),
                        href,
                        read_only: r.get(5)?,
                        shared: r.get(6)?,
                    },
                    subscribed: r.get::<i64>(7)? != 0,
                })
            })
            .optional()?)
    }

    /// Up to `limit` index rows (row id, stored item, `Indexed` JSON) of
    /// calendar `calendar` after row `after`, oldest first, whose span
    /// overlaps `[from, to)`, or that start before `to` and repeat past what
    /// the index keeps ([`RULE_CUT`]).
    pub(crate) fn export_rows_page(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        (from, to): (i64, i64),
        after: i64,
        limit: usize,
    ) -> Result<Vec<(i64, i64, String)>> {
        Ok(self.conn.query_map(
            &format!(
                "SELECT e.id, e.item_id, e.data FROM calendar_events e \
                 WHERE e.collection_id = ?1 AND e.account_id = ?2 AND e.id > ?3 \
                     AND e.span_start < ?5 AND (e.span_end > ?4 OR e.data LIKE ?6) \
                     AND {NOT_GONE_ROW} \
                 ORDER BY e.id LIMIT ?7"
            ),
            params![
                calendar.0,
                account.0,
                after,
                from,
                to,
                RULE_CUT,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)?, r.get::<String>(2)?)),
        )?)
    }

    /// Up to `limit` stored items of calendar `calendar` after item `after`
    /// that have no index row (not read as events: All Events still holds
    /// them, so Only These Dates does too).
    pub(crate) fn export_unindexed_page(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        after: i64,
        limit: usize,
    ) -> Result<Vec<i64>> {
        Ok(self.conn.query_map(
            &format!(
                "SELECT d.id FROM dav_items d \
                 WHERE d.collection_id = ?1 AND d.account_id = ?2 AND d.id > ?3 \
                     AND NOT EXISTS (SELECT 1 FROM calendar_events e WHERE e.item_id = d.id) \
                     AND {NOT_GONE_ITEM} \
                 ORDER BY d.id LIMIT ?4"
            ),
            params![
                calendar.0,
                account.0,
                after,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |r| r.get::<i64>(0),
        )?)
    }

    /// Up to `limit` stored items (id, text) of calendar `calendar` after
    /// item `after`, oldest stored first.
    pub(crate) fn export_items_page(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        after: i64,
        limit: usize,
    ) -> Result<Vec<(i64, Vec<u8>)>> {
        Ok(self.conn.query_map(
            &format!(
                "SELECT d.id, d.raw FROM dav_items d \
                 WHERE d.collection_id = ?1 AND d.account_id = ?2 AND d.id > ?3 \
                     AND {NOT_GONE_ITEM} \
                 ORDER BY d.id LIMIT ?4"
            ),
            params![
                calendar.0,
                account.0,
                after,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |r| Ok((r.get::<i64>(0)?, r.get::<Vec<u8>>(1)?)),
        )?)
    }

    /// The stored items `ids` (a page: at most
    /// [`EXPORT_PAGE_ITEMS`](crate::calendar::export::EXPORT_PAGE_ITEMS)) of
    /// calendar `calendar`, oldest stored first.
    pub(crate) fn export_items_by_id(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        ids: &[i64],
    ) -> Result<Vec<(i64, Vec<u8>)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; ids.len()].join(", ");
        let mut values = vec![Value::Integer(calendar.0), Value::Integer(account.0)];
        values.extend(ids.iter().map(|&id| Value::Integer(id)));
        Ok(self.conn.query_map(
            &format!(
                "SELECT d.id, d.raw FROM dav_items d \
                 WHERE d.collection_id = ? AND d.account_id = ? AND d.id IN ({marks}) \
                     AND {NOT_GONE_ITEM} \
                 ORDER BY d.id"
            ),
            params_from_iter(values),
            |r| Ok((r.get::<i64>(0)?, r.get::<Vec<u8>>(1)?)),
        )?)
    }
}
