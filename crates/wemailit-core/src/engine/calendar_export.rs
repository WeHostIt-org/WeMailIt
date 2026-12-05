//! Exporting a calendar as a calendar file ([`crate::calendar::export`],
//! `design/mockups/calendar-export-save-all.html`, decisions D2 to D6).
//!
//! Made from the stored copy only: nothing is asked of the mail server and
//! nothing is changed, so the desktop app exports while offline. The
//! calendar is looked up within the owner's accounts the scope sees (another
//! person's is "not found"); a subscription is refused; the file is at most
//! [`MAX_EXPORT_BYTES`]. The log records the calendar and the counts, never a
//! name or anything of an event.

use std::collections::HashSet;

use super::calendar::viewer_zone;
use super::Scope;
use crate::calendar::event::{occurrences, Indexed};
use crate::calendar::export::{
    export_file_name, window_of, CalendarExport, ExportDates, Joiner, MAX_EXPORT_BYTES,
};
use crate::error::{Error, Result};
use crate::model::DavCollectionId;

/// Why a subscribed calendar is not exported (D2).
const SUBSCRIBED: &str = "A subscribed calendar is not exported: the site it comes from \
                          publishes its own calendar file";
/// Why a file is not made (D6, D10).
const TOO_LARGE: &str = "These events are more than WeMailIt exports at once (16 MB). Choose \
                         fewer dates";

/// The stored items with an occurrence in `[from, to)` among `rows` (item,
/// `Indexed` JSON). A row that cannot be read, or whose days cannot all be
/// worked out within the work allowed, keeps its item (a file with one event
/// too many beats one that silently lacks one).
fn items_in_window(
    rows: &[(i64, String)],
    from: i64,
    to: i64,
    viewer: &jiff::tz::TimeZone,
) -> HashSet<i64> {
    let mut out = HashSet::new();
    for (item, data) in rows {
        if out.contains(item) {
            continue;
        }
        let keep = match serde_json::from_str::<Indexed>(data) {
            Ok(ev) => {
                let (found, cut) = occurrences(&ev, from, to, viewer, 1);
                !found.is_empty() || cut
            }
            Err(_) => true,
        };
        if keep {
            out.insert(*item);
        }
    }
    out
}

impl Scope {
    /// [`OwnerHandle::export_calendar`](crate::OwnerHandle::export_calendar).
    pub(crate) async fn export_calendar(
        &self,
        id: DavCollectionId,
        dates: Option<ExportDates>,
    ) -> Result<CalendarExport> {
        let window = match &dates {
            Some(d) => {
                let viewer = viewer_zone(&d.time_zone)?;
                let (from, to) = window_of(d, &viewer)?;
                Some((from, to, viewer))
            }
            None => None,
        };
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
        let joined = self
            .db()
            .read(move |s| {
                let mut joiner = Joiner::new(&name, MAX_EXPORT_BYTES);
                let whole = match window {
                    Some((from, to, viewer)) => {
                        // A day either side for the index's own widening of
                        // floating and all-day spans; the occurrences decide.
                        let rows = s.export_rows(cal_id, account, from - 86_400, to + 86_400)?;
                        let only = items_in_window(&rows, from, to, &viewer);
                        s.export_items(
                            cal_id,
                            account,
                            Some((&only, from - 86_400, to + 86_400)),
                            &mut joiner,
                        )?
                    }
                    None => s.export_items(cal_id, account, None, &mut joiner)?,
                };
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
            zone_clashes = joined.zone_clashes,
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
}
