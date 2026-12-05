//! What exporting a calendar reads ([`crate::calendar::export`]): the
//! calendar, owner-scoped like every calendar query (another owner's, one of
//! an account the scope does not see and one left from an earlier host are
//! "not found"), the index rows of a date range and the stored items. Only
//! reads; Recently Deleted (`calendar_deleted`) is never read.

use std::collections::HashSet;
use std::ops::ControlFlow;

use wemailit_sql::{params, params_from_iter, OptionalExt, Value};

use super::calendar::EVENT_CALENDAR;
use super::contacts::visible_clause;
use super::{Store, Visible, WritableCalendar};
use crate::calendar::export::Joiner;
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

    /// The index rows (stored item, `Indexed` JSON) of calendar `calendar`
    /// whose span overlaps `[from, to)`.
    pub(crate) fn export_rows(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        from: i64,
        to: i64,
    ) -> Result<Vec<(i64, String)>> {
        Ok(self.conn.query_map(
            "SELECT e.item_id, e.data FROM calendar_events e \
             WHERE e.collection_id = ?1 AND e.account_id = ?2 \
                 AND e.span_start < ?4 AND e.span_end > ?3 \
             ORDER BY e.item_id",
            params![calendar.0, account.0, from, to],
            |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?)),
        )?)
    }

    /// Joins the stored items of calendar `calendar` into `joiner`, oldest
    /// stored first; with `only`, just the items it names among those with
    /// an index row overlapping its `[from, to)`. `false` when the file would
    /// pass its size.
    pub(crate) fn export_items(
        &self,
        calendar: DavCollectionId,
        account: AccountId,
        only: Option<(&HashSet<i64>, i64, i64)>,
        joiner: &mut Joiner,
    ) -> Result<bool> {
        let mut whole = true;
        let mut each = |r: &wemailit_sql::Row<'_>| -> wemailit_sql::Result<ControlFlow<()>> {
            let id: i64 = r.get(0)?;
            if only.is_some_and(|(o, ..)| !o.contains(&id)) {
                return Ok(ControlFlow::Continue(()));
            }
            let raw: Vec<u8> = r.get(1)?;
            whole = joiner.push(&raw);
            Ok(if whole {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            })
        };
        match only {
            Some((_, from, to)) => self.conn.query_until(
                "SELECT d.id, d.raw FROM dav_items d \
                 WHERE d.collection_id = ?1 AND d.account_id = ?2 AND d.id IN ( \
                     SELECT e.item_id FROM calendar_events e \
                     WHERE e.collection_id = ?1 AND e.span_start < ?4 AND e.span_end > ?3) \
                 ORDER BY d.id",
                params![calendar.0, account.0, from, to],
                &mut each,
            )?,
            None => self.conn.query_until(
                "SELECT d.id, d.raw FROM dav_items d \
                 WHERE d.collection_id = ?1 AND d.account_id = ?2 ORDER BY d.id",
                params![calendar.0, account.0],
                &mut each,
            )?,
        }
        Ok(whole)
    }
}
