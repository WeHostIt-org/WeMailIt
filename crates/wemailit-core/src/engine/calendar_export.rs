//! Exporting a calendar as a calendar file ([`crate::calendar::export`],
//! `design/mockups/calendar-export-save-all.html`, decisions D2 to D6).
//!
//! Made from the stored copy only: nothing is asked of the mail server and
//! nothing is changed, so the desktop app exports while offline. The
//! calendar is looked up within the owner's accounts the scope sees (another
//! person's is "not found"); a subscription is refused; the file is at most
//! [`MAX_EXPORT_BYTES`]. The log records the calendar and the counts, never a
//! name or anything of an event.
//!
//! - **Bounded.** One of the engine's export turns
//!   ([`EXPORTS_ENGINE_WIDE`](crate::calendar::export::EXPORTS_ENGINE_WIDE),
//!   with the searches' fewer than its reader connections), waited for at
//!   most [`EXPORT_WAIT`], else busy; the stored copy is read in small pages
//!   (`store/calendar_export.rs`).
//! - **Only These Dates** keeps the items with an occurrence between the
//!   days, and, by the rule that a file with one event too many beats one
//!   that silently lacks one: items whose index row cannot be read, series
//!   whose days the index cannot all keep (`rule_unsupported`) and that
//!   start before the last day, and items with no index row at all (as All
//!   Events holds them).

use std::collections::BTreeSet;

use super::Scope;
use crate::calendar::event::{occurrences, Indexed};
use crate::calendar::export::{
    export_file_name, window_in_zone, CalendarExport, ExportDates, Joiner, EXPORT_PAGE_ITEMS,
    EXPORT_PAGE_ROWS, EXPORT_WAIT, MAX_EXPORT_BYTES,
};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId};
use crate::store::Store;

/// Why a subscribed calendar is not exported (D2).
const SUBSCRIBED: &str = "A subscribed calendar is not exported: the site it comes from \
                          publishes its own calendar file";
/// Why a file is not made (D6, D10).
const TOO_LARGE: &str = "These events are more than WeMailIt exports at once (16 MB). Choose \
                         fewer dates";
/// Why an export waits no longer.
const BUSY: &str = "Other calendar files are being made right now; try again in a moment";
/// Item ids read at once when looking for items with no index row.
const UNINDEXED_PAGE: usize = 512;

/// Whether the item of index row `data` goes into a file of `[from, to)`:
/// it has an occurrence there, or its days cannot all be worked out (within
/// the work allowed, or past what the index keeps), or the row cannot be
/// read.
fn keeps(data: &str, from: i64, to: i64, viewer: &jiff::tz::TimeZone) -> bool {
    match serde_json::from_str::<Indexed>(data) {
        Ok(ev) => {
            if ev.rule_unsupported {
                return true;
            }
            let (found, cut) = occurrences(&ev, from, to, viewer, 1);
            !found.is_empty() || cut
        }
        Err(_) => true,
    }
}

/// The stored items of calendar `cal` a file of `[from, to)` holds, oldest
/// stored first (see the module docs), the index read a page at a time.
fn items_between(
    s: &Store,
    (cal, account): (DavCollectionId, AccountId),
    (from, to): (i64, i64),
    viewer: &jiff::tz::TimeZone,
) -> Result<BTreeSet<i64>> {
    let mut out = BTreeSet::new();
    // A day either side for the index's own widening of floating and
    // all-day spans; the occurrences decide.
    let wide = (from.saturating_sub(86_400), to.saturating_add(86_400));
    let mut after = 0i64;
    loop {
        let page = s.export_rows_page(cal, account, wide, after, EXPORT_PAGE_ROWS)?;
        for (_, item, data) in &page {
            if !out.contains(item) && keeps(data, from, to, viewer) {
                out.insert(*item);
            }
        }
        match page.last() {
            Some((row, ..)) if page.len() == EXPORT_PAGE_ROWS => after = *row,
            _ => break,
        }
    }
    let mut after = 0i64;
    loop {
        let page = s.export_unindexed_page(cal, account, after, UNINDEXED_PAGE)?;
        out.extend(page.iter().copied());
        match page.last() {
            Some(&last) if page.len() == UNINDEXED_PAGE => after = last,
            _ => break,
        }
    }
    Ok(out)
}

/// Joins the stored items of calendar `cal` into `joiner` (all of them, or
/// those `only` names), a page of [`EXPORT_PAGE_ITEMS`] at a time; `false`
/// when the file would pass its size.
fn join_items(
    s: &Store,
    (cal, account): (DavCollectionId, AccountId),
    only: Option<&BTreeSet<i64>>,
    joiner: &mut Joiner,
) -> Result<bool> {
    let push_all = |joiner: &mut Joiner, page: Vec<(i64, Vec<u8>)>| {
        page.iter().all(|(_, raw)| joiner.push(raw))
    };
    if let Some(only) = only {
        let ids: Vec<i64> = only.iter().copied().collect();
        for chunk in ids.chunks(EXPORT_PAGE_ITEMS) {
            if !push_all(joiner, s.export_items_by_id(cal, account, chunk)?) {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    let mut after = 0i64;
    loop {
        let page = s.export_items_page(cal, account, after, EXPORT_PAGE_ITEMS)?;
        let (len, last) = (page.len(), page.last().map(|p| p.0));
        if !push_all(joiner, page) {
            return Ok(false);
        }
        match last {
            Some(last) if len == EXPORT_PAGE_ITEMS => after = last,
            _ => return Ok(true),
        }
    }
}

/// One of the engine's export turns; waits up to [`EXPORT_WAIT`], else
/// busy.
async fn export_turn(inner: &super::Inner) -> Result<tokio::sync::OwnedSemaphorePermit> {
    match tokio::time::timeout(EXPORT_WAIT, inner.export_slots.clone().acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(Error::Internal("export turns closed".into())),
        Err(_) => Err(Error::Busy(BUSY.into())),
    }
}

impl Scope {
    /// [`OwnerHandle::export_calendar`](crate::OwnerHandle::export_calendar).
    pub(crate) async fn export_calendar(
        &self,
        id: DavCollectionId,
        dates: Option<ExportDates>,
    ) -> Result<CalendarExport> {
        let window = dates.as_ref().map(window_in_zone).transpose()?;
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let found = self
            .db()
            .read(move |s| s.export_calendar_of(&owner, &visible, id))
            .await?
            .ok_or(Error::NotFound {
                what: "calendar",
                id: id.0,
            })?;
        if found.subscribed {
            return Err(Error::Refused(SUBSCRIBED.into()));
        }
        let cal = found.calendar;
        let (cal_id, account, name) = (cal.id, cal.account, cal.name.clone());
        let _turn = export_turn(&self.engine.inner).await?;
        let joined = self
            .db()
            .read(move |s| {
                let mut joiner = Joiner::new(&name, MAX_EXPORT_BYTES);
                let only = match &window {
                    Some((from, to, viewer)) => {
                        Some(items_between(s, (cal_id, account), (*from, *to), viewer)?)
                    }
                    None => None,
                };
                let whole = join_items(s, (cal_id, account), only.as_ref(), &mut joiner)?;
                Ok(whole.then(|| joiner.finish()))
            })
            .await?
            .ok_or_else(|| Error::TooMany(TOO_LARGE.into()))?;
        tracing::info!(
            owner = %self.owner,
            account = %account,
            calendar = cal_id.0,
            count = joined.count,
            skipped = joined.skipped,
            zones_renamed = joined.zone_clashes,
            dates = dates.is_some(),
            "calendar exported"
        );
        Ok(CalendarExport {
            file_name: export_file_name(&cal.name, dates.as_ref()),
            ics: joined.text,
            count: joined.count,
            skipped: joined.skipped,
        })
    }

    /// Holds every export turn of the engine (tests: the next export is
    /// busy).
    #[cfg(test)]
    pub(crate) fn hold_export_turns(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.engine
            .inner
            .export_slots
            .clone()
            .try_acquire_many_owned(
                u32::try_from(crate::calendar::export::EXPORTS_ENGINE_WIDE).unwrap_or(u32::MAX),
            )
            .expect("no export is running")
    }
}
