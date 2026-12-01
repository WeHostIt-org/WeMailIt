//! Searching events ([`crate::calendar::search`]): the index rows of the
//! shown calendars in the window are read in one snapshot and matched there
//! (within the caps and [`SEARCH_TIME`]), then each match is placed at its
//! next occurrence (or its latest past one) off the runtime, within one
//! work budget, as an events query is.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::time::Instant;

use super::calendar::{viewer_zone, RangeTurn};
use super::Scope;
use crate::calendar::event::{day_text, occurrences_within, shown_zone, Details, Indexed, Occ};
use crate::calendar::rrule::{Budget, RANGE_WORK};
use crate::calendar::search::{
    EventSearch, Matcher, RowMatch, RowText, SearchHit, SearchResults, MAX_SEARCH_BYTES,
    MAX_SEARCH_MATCHES, MAX_SEARCH_RESULTS, MAX_SEARCH_ROWS, SEARCH_AHEAD_SECONDS,
    SEARCH_BACK_SECONDS, SEARCH_TIME,
};
use crate::calendar::{Occurrence, PartStat, MAX_OCCURRENCES_PER_EVENT};
use crate::error::{Error, Result};
use crate::store::SearchRow;

/// One day, in seconds.
const DAY: i64 = 86_400;
/// The step back when looking for a series' latest past occurrence.
const PAST_STEP: i64 = 31 * DAY;

/// A row that matched.
struct Found {
    row: SearchRow,
    ev: Indexed,
    how: RowMatch,
    my_answer: Option<PartStat>,
    declined: bool,
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl Scope {
    /// [`OwnerHandle::search_calendar_events`](crate::OwnerHandle::search_calendar_events).
    pub(crate) async fn search_calendar_events(
        &self,
        search: EventSearch,
    ) -> Result<SearchResults> {
        let viewer = viewer_zone(&search.time_zone)?;
        let matcher = Matcher::new(&search.text)?;
        let now = unix_now();
        let from = now.saturating_sub(SEARCH_BACK_SECONDS);
        let to = now.saturating_add(SEARCH_AHEAD_SECONDS);
        let mut results = SearchResults {
            hits: Vec::new(),
            from,
            to,
            now,
            truncated: false,
        };
        let Some(matcher) = matcher else {
            // Nothing typed can match anything: nothing is read.
            return Ok(results);
        };
        let own = self.own_addresses().await?;
        let visible = self.calendar_visible().await?;
        // One of the events queries' turns: the rows read and expanded are
        // held only while it lasts.
        let _turn = RangeTurn::take(&self.engine.inner, &self.owner).await?;
        let owner = self.owner.clone();
        let show_declined = search.show_declined;
        let deadline = Instant::now() + SEARCH_TIME;
        let (found, left_out) = self
            .db()
            .read(move |s| {
                let mut found: Vec<Found> = Vec::new();
                let left_out = s.calendar_search_scan(
                    &owner,
                    &visible,
                    from,
                    to,
                    MAX_SEARCH_ROWS,
                    MAX_SEARCH_BYTES,
                    |row| {
                        if Instant::now() >= deadline || found.len() >= MAX_SEARCH_MATCHES {
                            return ControlFlow::Break(());
                        }
                        let Ok(ev) = serde_json::from_str::<Indexed>(&row.data) else {
                            return ControlFlow::Continue(());
                        };
                        let mine: Vec<String> =
                            own.get(&row.account).cloned().into_iter().collect();
                        let declined = ev.declined_by(&mine);
                        if declined && !show_declined {
                            return ControlFlow::Continue(());
                        }
                        let details: Details =
                            serde_json::from_str(&row.details).unwrap_or_default();
                        let Some(how) =
                            matcher.matches(&RowText::of(&ev.summary, &ev.location, &details))
                        else {
                            return ControlFlow::Continue(());
                        };
                        let my_answer = ev.my_answer(&mine);
                        found.push(Found {
                            row: SearchRow {
                                data: String::new(),
                                details: String::new(),
                                ..row
                            },
                            ev,
                            how,
                            my_answer,
                            declined,
                        });
                        ControlFlow::Continue(())
                    },
                )?;
                Ok((found, left_out))
            })
            .await?;
        let (hits, cut) =
            tokio::task::spawn_blocking(move || place(&found, from, to, now, &viewer))
                .await
                .map_err(|_| Error::Internal("searching events stopped".into()))?;
        results.hits = hits;
        results.truncated = left_out || cut;
        Ok(results)
    }
}

/// The occurrence a result shows: the first one not ended at `now` (within
/// `to`), else the latest one since `from`; `true` when upcoming.
fn shown_occurrence(
    ev: &Indexed,
    from: i64,
    to: i64,
    now: i64,
    viewer: &jiff::tz::TimeZone,
    budget: &Budget,
) -> Option<(Occ, bool)> {
    let (ahead, _) = occurrences_within(ev, now, to, viewer, MAX_OCCURRENCES_PER_EVENT, budget);
    if let Some(o) = ahead.into_iter().min_by_key(|o| (o.start, o.key)) {
        return Some((o, true));
    }
    let repeats = ev.rule.is_some() || !ev.rdates.is_empty();
    let step = if repeats { PAST_STEP } else { now - from };
    let mut end = now;
    while end > from && !budget.spent() {
        let start = end.saturating_sub(step).max(from);
        let (past, _) =
            occurrences_within(ev, start, end, viewer, MAX_OCCURRENCES_PER_EVENT, budget);
        if let Some(o) = past
            .into_iter()
            .max_by_key(|o| (o.start, std::cmp::Reverse(o.key)))
        {
            return Some((o, false));
        }
        end = start;
    }
    None
}

/// The occurrence of a found row.
fn occurrence(f: &Found, o: &Occ) -> Occurrence {
    let ev = &f.ev;
    Occurrence {
        key: format!("{}@{}", f.row.id.0, o.key),
        event: f.row.id,
        calendar: f.row.calendar,
        account: f.row.account,
        summary: ev.summary.clone(),
        location: ev.location.clone(),
        start: o.start,
        end: o.end,
        all_day: o.days.is_some(),
        start_date: o.days.map(|d| day_text(d.0)),
        end_date: o.days.map(|d| day_text(d.1)),
        time_zone: shown_zone(ev),
        status: ev.status,
        free: ev.free,
        repeats: ev.repeats,
        changed: ev.recurrence_key.is_some(),
        rule_unsupported: ev.rule_unsupported,
        read_only: f.row.read_only,
        my_answer: f.my_answer,
        declined: f.declined,
    }
}

/// The order of results within their group: upcoming soonest first, past
/// newest first; then by event and key (the same order every time).
fn order(a: &SearchHit, b: &SearchHit) -> std::cmp::Ordering {
    let (x, y) = (&a.occurrence, &b.occurrence);
    b.upcoming
        .cmp(&a.upcoming)
        .then(if a.upcoming {
            x.start.cmp(&y.start)
        } else {
            y.start.cmp(&x.start)
        })
        .then(x.event.0.cmp(&y.event.0))
        .then(x.key.cmp(&y.key))
}

/// Places each found row and keeps one result per stored item (a series
/// and its changed occurrences show once: the soonest ahead, else the
/// latest); `true` when something was left out.
fn place(
    found: &[Found],
    from: i64,
    to: i64,
    now: i64,
    viewer: &jiff::tz::TimeZone,
) -> (Vec<SearchHit>, bool) {
    let budget = Budget::new(RANGE_WORK);
    let mut best: HashMap<i64, SearchHit> = HashMap::new();
    for f in found {
        if budget.spent() {
            break;
        }
        let Some((o, upcoming)) = shown_occurrence(&f.ev, from, to, now, viewer, &budget) else {
            continue;
        };
        let hit = SearchHit {
            occurrence: occurrence(f, &o),
            upcoming,
            matched: f.how.matched.clone(),
            excerpt: f.how.excerpt.clone(),
        };
        match best.entry(f.row.item) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(hit);
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                if order(&hit, o.get()).is_lt() {
                    o.insert(hit);
                }
            }
        }
    }
    let mut cut = budget.spent();
    let mut hits: Vec<SearchHit> = best.into_values().collect();
    hits.sort_by(order);
    let upcoming = hits.iter().filter(|h| h.upcoming).count();
    let past = hits.len() - upcoming;
    if upcoming > MAX_SEARCH_RESULTS || past > MAX_SEARCH_RESULTS {
        cut = true;
        let mut kept = Vec::with_capacity(2 * MAX_SEARCH_RESULTS);
        kept.extend(
            hits.iter()
                .filter(|h| h.upcoming)
                .take(MAX_SEARCH_RESULTS)
                .cloned(),
        );
        kept.extend(
            hits.iter()
                .filter(|h| !h.upcoming)
                .take(MAX_SEARCH_RESULTS)
                .cloned(),
        );
        hits = kept;
    }
    (hits, cut)
}
