//! Searching events ([`crate::calendar::search`]): the index rows of the
//! shown calendars in the window are read in batches, each in a short read
//! of its own (a keyset cursor on the event id), and matched after the
//! reader connection is given back, off the async threads (within the caps
//! and [`SEARCH_TIME`](crate::calendar::search::SEARCH_TIME)); then each
//! match is placed at its next occurrence (or its latest past one) within
//! one work budget, as an events query is. A search holds one of the
//! owner's events-query turns and one of the engine's few search turns
//! ([`SEARCHES_ENGINE_WIDE`]); the future stops at the next batch when its
//! caller drops it (a request that went away).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use super::calendar::{viewer_zone, RangeTurn};
use super::Scope;
use crate::calendar::event::{
    day_text, occurrences_within, rule_summary, shown_zone, Details, Indexed, Occ,
};
use crate::calendar::rrule::{Budget, RANGE_WORK};
use crate::calendar::search::{
    EventSearch, Matcher, RowMatch, RowText, SearchCaps, SearchHit, SearchResults,
    SEARCHES_ENGINE_WIDE, SEARCH_AHEAD_SECONDS, SEARCH_BACK_SECONDS, SEARCH_READER_WAIT,
    SEARCH_WAIT,
};
use crate::calendar::{EventStatus, Occurrence, PartStat, RuleSummary, MAX_OCCURRENCES_PER_EVENT};
use crate::error::{Error, Result};
use crate::store::{EventSearchPage, SearchRow};

/// One day, in seconds.
const DAY: i64 = 86_400;
/// The step back when looking for a series' latest past occurrence.
const PAST_STEP: i64 = 31 * DAY;

/// A row that matched (its text dropped).
struct Found {
    row: SearchRow,
    ev: Indexed,
    how: RowMatch,
    my_answer: Option<PartStat>,
    declined: bool,
    rule: Option<RuleSummary>,
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// What one batch's matching gives back.
struct Matched {
    found: Vec<Found>,
    /// The time or the match cap stopped it.
    stopped: bool,
}

/// Parses and matches one batch of rows (on a blocking thread), stopping
/// at `deadline` or when `room` matches were found.
fn match_batch(
    rows: Vec<SearchRow>,
    matcher: &Matcher,
    own: &HashMap<crate::model::AccountId, String>,
    show_declined: bool,
    deadline: Instant,
    room: usize,
) -> Matched {
    let mut out = Matched {
        found: Vec::new(),
        stopped: false,
    };
    for row in rows {
        if Instant::now() >= deadline || out.found.len() >= room {
            out.stopped = true;
            break;
        }
        let Ok(ev) = serde_json::from_str::<Indexed>(&row.data) else {
            continue;
        };
        let mine: Vec<String> = own.get(&row.account).cloned().into_iter().collect();
        let declined = ev.declined_by(&mine);
        if declined && !show_declined {
            continue;
        }
        let details: Details = serde_json::from_str(&row.details).unwrap_or_default();
        let Some(how) = matcher.matches(&RowText::of(&ev.summary, &ev.location, &details)) else {
            continue;
        };
        let my_answer = ev.my_answer(&mine);
        let rule = details
            .rule
            .as_ref()
            .filter(|_| ev.recurrence_key.is_none())
            .map(|r| rule_summary(r, details.rule_parts.as_ref()));
        out.found.push(Found {
            row: SearchRow {
                data: String::new(),
                details: String::new(),
                ..row
            },
            ev,
            how,
            my_answer,
            declined,
            rule,
        });
    }
    out
}

/// One of the engine's search turns
/// ([`SEARCHES_ENGINE_WIDE`]); waits up to [`SEARCH_WAIT`], else busy.
async fn search_turn(inner: &super::Inner) -> Result<tokio::sync::OwnedSemaphorePermit> {
    debug_assert!(inner.search_slots.available_permits() <= SEARCHES_ENGINE_WIDE);
    match tokio::time::timeout(SEARCH_WAIT, inner.search_slots.clone().acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(Error::Internal("search turns closed".into())),
        Err(_) => Err(Error::Busy(
            "Many searches are running at once; try again in a moment".into(),
        )),
    }
}

impl Scope {
    /// [`OwnerHandle::search_calendar_events`](crate::OwnerHandle::search_calendar_events).
    pub(crate) async fn search_calendar_events(
        &self,
        search: EventSearch,
    ) -> Result<SearchResults> {
        self.search_events_within(search, SearchCaps::default())
            .await
    }

    /// A search within `caps`.
    pub(crate) async fn search_events_within(
        &self,
        search: EventSearch,
        caps: SearchCaps,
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
        let scan = ScanInput {
            words: Arc::new(matcher),
            own: Arc::new(self.own_addresses().await?),
            visible: Arc::new(self.calendar_visible().await?),
            show_declined: search.show_declined,
            from,
            to,
        };
        // One of the owner's events-query turns and one of the engine's
        // search turns: the rows found are held only while they last.
        let _turn = RangeTurn::take(&self.engine.inner, &self.owner).await?;
        let _search = search_turn(&self.engine.inner).await?;
        let (found, cut, deadline) = self.scan(&scan, &caps).await?;
        let deadline = deadline.unwrap_or_else(|| Instant::now() + caps.time);
        let results_cap = caps.results;
        let (hits, placed_cut) = tokio::task::spawn_blocking(move || {
            place(&found, from, to, now, &viewer, deadline, results_cap)
        })
        .await
        .map_err(|_| Error::Internal("searching events stopped".into()))?;
        results.hits = hits;
        results.truncated = cut || placed_cut;
        Ok(results)
    }

    /// Reads the rows in batches (each in a short read of its own) and
    /// matches each batch off the async threads with no reader held: the
    /// rows found, whether something was left out, and the deadline (from
    /// the first reader held). Dropping the future stops it at the next
    /// batch.
    async fn scan(
        &self,
        input: &ScanInput,
        caps: &SearchCaps,
    ) -> Result<(Vec<Found>, bool, Option<Instant>)> {
        let (from, to, show_declined) = (input.from, input.to, input.show_declined);
        let mut found: Vec<Found> = Vec::new();
        let mut cut = false;
        let (mut after, mut upper, mut rows_read, mut bytes_read) = (0i64, None, 0usize, 0usize);
        let mut deadline: Option<Instant> = None;
        loop {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                cut = true;
                break;
            }
            let limit = caps.batch.min(caps.rows - rows_read);
            if limit == 0 {
                cut = true;
                break;
            }
            let page = EventSearchPage {
                from,
                to,
                after,
                upper,
                limit,
                max_bytes: caps.bytes - bytes_read,
            };
            let (owner, vis) = (self.owner.clone(), input.visible.clone());
            let read = self
                .db()
                .read_within(SEARCH_READER_WAIT, move |s| {
                    // The time counts from here: the reader is held.
                    let held = Instant::now();
                    Ok((held, s.calendar_search_batch(&owner, &vis, &page)?))
                })
                .await;
            let (held, batch) = match read {
                Ok(read) => read,
                // No reader for the first batch: busy, try again (never an
                // empty answer). Later: what was found, cut short.
                Err(e @ Error::Busy(_)) if deadline.is_none() => return Err(e),
                Err(Error::Busy(_)) => {
                    cut = true;
                    break;
                }
                Err(e) => return Err(e),
            };
            let deadline = *deadline.get_or_insert(held + caps.time);
            upper = Some(batch.upper);
            rows_read += batch.rows.len();
            bytes_read += batch
                .rows
                .iter()
                .map(|r| r.data.len() + r.details.len())
                .sum::<usize>();
            let last = batch.read < limit && !batch.cut;
            cut |= batch.cut;
            if let Some(r) = batch.rows.last() {
                after = r.id.0;
            }
            #[cfg(test)]
            if let Some(pause) = &caps.pause {
                pause.read.notify_one();
                pause
                    .go
                    .acquire()
                    .await
                    .map_err(|_| Error::Internal("paused".into()))?
                    .forget();
            }
            // Matched off the async threads, with no reader held.
            let (m, o) = (input.words.clone(), input.own.clone());
            let room = caps.matches - found.len();
            let batch_found = tokio::task::spawn_blocking(move || {
                match_batch(batch.rows, &m, &o, show_declined, deadline, room)
            })
            .await
            .map_err(|_| Error::Internal("searching events stopped".into()))?;
            found.extend(batch_found.found);
            if batch_found.stopped {
                cut = true;
                break;
            }
            if last || cut {
                break;
            }
        }
        Ok((found, cut, deadline))
    }
}

/// What a search's scan needs.
struct ScanInput {
    words: Arc<Matcher>,
    own: Arc<HashMap<crate::model::AccountId, String>>,
    visible: Arc<Vec<crate::store::Visible>>,
    show_declined: bool,
    from: i64,
    to: i64,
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

/// Whether `a` is a better result for a stored item than `b`: one that is
/// not cancelled wins over a cancelled one (a day the organizer called off
/// is never a series' "next time" while another one is still on), then
/// [`order`].
fn better(a: &SearchHit, b: &SearchHit) -> bool {
    let off = |h: &SearchHit| h.occurrence.status == EventStatus::Cancelled;
    off(a)
        .cmp(&off(b))
        .then_with(|| order(a, b))
        .is_lt()
}

/// Places each found row and keeps one result per stored item (a series
/// and its changed occurrences show once: the soonest ahead that is not
/// cancelled, else the latest); `true` when something was left out (the
/// work budget, the time, or more than `cap` upcoming or past results).
fn place(
    found: &[Found],
    from: i64,
    to: i64,
    now: i64,
    viewer: &jiff::tz::TimeZone,
    deadline: Instant,
    cap: usize,
) -> (Vec<SearchHit>, bool) {
    let budget = Budget::new(RANGE_WORK);
    let mut best: HashMap<i64, SearchHit> = HashMap::new();
    let mut cut = false;
    for f in found {
        if budget.spent() || Instant::now() >= deadline {
            cut = true;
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
            rule: f.rule.clone(),
        };
        match best.entry(f.row.item) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(hit);
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                if better(&hit, o.get()) {
                    o.insert(hit);
                }
            }
        }
    }
    cut |= budget.spent();
    let mut hits: Vec<SearchHit> = best.into_values().collect();
    hits.sort_by(order);
    let upcoming = hits.iter().filter(|h| h.upcoming).count();
    let past = hits.len() - upcoming;
    if upcoming > cap || past > cap {
        cut = true;
        let mut kept = Vec::with_capacity(2 * cap);
        kept.extend(hits.iter().filter(|h| h.upcoming).take(cap).cloned());
        kept.extend(hits.iter().filter(|h| !h.upcoming).take(cap).cloned());
        hits = kept;
    }
    (hits, cut)
}
