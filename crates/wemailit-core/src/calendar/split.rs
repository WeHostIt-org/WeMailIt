//! "This One And All After It" (calendar-next.html): a series split in two
//! at one of its occurrences, as text work on the stored item. The engine's
//! side (the record, the order of the writes, the checks) is
//! `engine::calendar_split`.
//!
//! - **The original series ends before the occurrence.** A series counted
//!   by `COUNT` keeps the starts before it (`COUNT` = how many there were);
//!   any other series gets an `UNTIL` one second before the occurrence, in
//!   the form RFC 5545 asks: a `DATE` (the day before) for an all-day
//!   series, a floating time for a floating one, else UTC (the instant of
//!   the occurrence in its zone, so a change of the clocks in between does
//!   not matter).
//! - **The new series starts at the occurrence** with a new `UID`: the same
//!   event, its length kept, its rule counting what is left (`COUNT` less
//!   the starts before; `UNTIL` as it was).
//! - **The exceptions are shared out by their time**: removed days
//!   (`EXDATE`) and changed days (`RECURRENCE-ID`) before the occurrence
//!   stay with the original series; from the occurrence on they go to the
//!   new one (a day of a timed series written as a `DATE` by its day). One
//!   that cannot be read stays with the original.
//! - **Only what is safe.** A series with extra days (`RDATE`, `EXRULE`),
//!   several rules or a rule WeMailIt cannot expand is not split; nor is the
//!   first occurrence (that is the whole series), a day left out, or a time
//!   that is not one of the series'.
//!
//! Nothing here panics on any input.

use super::{
    escape, find_target, ical, ical_date, ical_local, instant, master_form, moment, moment_of,
    overrides_of, refused, stamp, to_frame, to_local, vtimezones, Doc, Edit, EventFields, Form,
    Kind, Moment, NotEditable, Repeat, Zones, DAY,
};
use crate::calendar::event::{event_key, until};
use crate::calendar::rrule::{self, Budget, ParsedRule, Starts, ITEM_WORK};

/// A series split in two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// The item with its series ended before the occurrence (and the
    /// exceptions from the occurrence on left out).
    pub shortened: Vec<u8>,
    /// A new item: the series from the occurrence on, named by the new
    /// `UID`, with the exceptions from the occurrence on.
    pub new_series: Vec<u8>,
    /// The new series' event key.
    pub new_key: String,
}

/// What both halves need of the series.
struct Series {
    master: usize,
    uid: Option<String>,
    form: Form,
    start: Moment,
    rule_line: usize,
    rule_value: String,
    /// Starts of the rule before the occurrence.
    before: u32,
    count: Option<u32>,
}

/// Whether time `m` (an exception of the series starting at `start`) is at
/// or after the occurrence: by its day for a day of a timed series, else in
/// the series' frame.
fn from_split(m: &Moment, start: &Moment, occurrence: i64) -> bool {
    if m.kind == Kind::Date && start.kind != Kind::Date {
        m.local.div_euclid(DAY) >= occurrence.div_euclid(DAY)
    } else {
        to_frame(m, start.kind, start.zone.as_ref(), start.tz.as_ref()) >= occurrence
    }
}

/// Whether time `m` is the occurrence itself (as [`from_split`]).
fn at_split(m: &Moment, start: &Moment, occurrence: i64) -> bool {
    if m.kind == Kind::Date && start.kind != Kind::Date {
        m.local.div_euclid(DAY) == occurrence.div_euclid(DAY)
    } else {
        to_frame(m, start.kind, start.zone.as_ref(), start.tz.as_ref()) == occurrence
    }
}

/// The series of `key` and its rule up to `occurrence` (frame seconds).
fn series(
    doc: &Doc<'_>,
    zones: &Zones<'_>,
    key: &str,
    occurrence: i64,
    own: &str,
) -> Result<Series, NotEditable> {
    let t = find_target(doc, key)?;
    if t.rid.is_some() {
        return Err(NotEditable::NotAnOccurrence);
    }
    let c = t.comp;
    if let Some(why) = refused(&doc.component(c), own) {
        return Err(why);
    }
    if doc.first(c, "RDATE").is_some() || doc.first(c, "EXRULE").is_some() {
        return Err(NotEditable::RuleUnsupported);
    }
    let rules = doc.props(c, "RRULE");
    let rule_line = match rules.as_slice() {
        [] => return Err(NotEditable::NotAnOccurrence),
        [one] => *one,
        _ => return Err(NotEditable::RuleUnsupported),
    };
    let (form, start) = master_form(doc, zones, c)?;
    let rule_value = doc
        .prop(rule_line)
        .map(|p| p.value.clone())
        .ok_or(NotEditable::Unreadable)?;
    let ParsedRule::Supported(rule, _) = rrule::parse(&rule_value, |u| until(u, &start)) else {
        return Err(NotEditable::RuleUnsupported);
    };
    // The first occurrence is the whole series: not split.
    if occurrence <= start.local {
        return Err(NotEditable::NotAnOccurrence);
    }
    let budget = Budget::new(ITEM_WORK);
    let mut starts = Starts::new(&rule, start.local, None, &budget);
    let mut before = 0u32;
    let mut found = false;
    for s in starts.by_ref() {
        if s >= occurrence {
            found = s == occurrence;
            break;
        }
        before = before.saturating_add(1);
    }
    if !found {
        return Err(if starts.capped {
            NotEditable::RuleUnsupported
        } else {
            NotEditable::NotAnOccurrence
        });
    }
    // A day left out is not one of the series' any more.
    for i in doc.props(c, "EXDATE") {
        let Some(p) = doc.prop(i) else { continue };
        for v in ical::split_list(&p.value) {
            if moment_of(v, p, zones).is_some_and(|m| at_split(&m, &start, occurrence)) {
                return Err(NotEditable::NotAnOccurrence);
            }
        }
    }
    for o in overrides_of(doc, c) {
        let Some(p) = doc.first(o, "RECURRENCE-ID").and_then(|i| doc.prop(i)) else {
            continue;
        };
        // A change of "this and all after it" (RANGE): the days after it
        // would lose it in the new series (review L2).
        if p.param("RANGE").is_some() {
            return Err(NotEditable::RuleUnsupported);
        }
        // A day changed on its own is not split at: it is its own event
        // (review L1).
        if moment(p, zones).is_some_and(|m| at_split(&m, &start, occurrence)) {
            return Err(NotEditable::NotAnOccurrence);
        }
    }
    Ok(Series {
        master: c,
        uid: t.uid,
        form,
        start,
        rule_line,
        rule_value,
        before,
        count: rule.count,
    })
}

/// Rule `value` with its `COUNT` and `UNTIL` left out and `end` (a
/// `COUNT=` or `UNTIL=` part, or nothing) added; every other part as
/// written, in its order.
fn with_end(value: &str, end: Option<&str>) -> String {
    let mut parts: Vec<&str> = value
        .split(';')
        .filter(|p| {
            let k = p.split_once('=').map_or(*p, |(k, _)| k).trim();
            !p.trim().is_empty()
                && !k.eq_ignore_ascii_case("COUNT")
                && !k.eq_ignore_ascii_case("UNTIL")
        })
        .collect();
    if let Some(end) = end {
        parts.push(end);
    }
    parts.join(";")
}

/// The `UNTIL` value ending series `s` right before `occurrence`.
fn until_before(s: &Series, occurrence: i64) -> Result<String, NotEditable> {
    Ok(match &s.form {
        Form::Date => ical_date(occurrence.div_euclid(DAY) - 1),
        Form::Floating => ical_local(occurrence - 1),
        Form::Utc => format!("{}Z", ical_local(occurrence - 1)),
        Form::Zoned(_) => {
            let at = instant(occurrence, s.start.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
            format!("{}Z", ical_local(at - 1))
        }
    })
}

/// Keeps the exceptions of series `s` in `doc` on one side of the split:
/// `later` those from the occurrence on, else those before it. A value
/// that cannot be read stays with the original (`later` false).
fn share_exceptions(
    doc: &mut Doc<'_>,
    zones: &Zones<'_>,
    s: &Series,
    occurrence: i64,
    later: bool,
) -> Result<(), NotEditable> {
    for i in doc.props(s.master, "EXDATE") {
        let Some(p) = doc.prop(i).cloned() else {
            continue;
        };
        let values: Vec<&str> = ical::split_list(&p.value).collect();
        let kept: Vec<&str> = values
            .iter()
            .copied()
            .filter(|v| {
                moment_of(v, &p, zones)
                    .map_or(!later, |m| from_split(&m, &s.start, occurrence) == later)
            })
            .collect();
        if kept.len() == values.len() {
            continue;
        }
        if kept.is_empty() {
            doc.set(i, Edit::Remove);
        } else {
            let line = doc
                .with_value(i, &kept.join(","))
                .ok_or(NotEditable::Unreadable)?;
            doc.set(i, Edit::Replace(line));
        }
    }
    for o in overrides_of(doc, s.master) {
        let side = doc
            .first(o, "RECURRENCE-ID")
            .and_then(|i| doc.prop(i))
            .and_then(|p| moment(p, zones))
            .is_some_and(|m| from_split(&m, &s.start, occurrence));
        if side != later {
            doc.remove_comp(o);
        }
    }
    Ok(())
}

/// The original series ended before `occurrence`.
fn shortened(
    raw: &[u8],
    zones: &Zones<'_>,
    s: &Series,
    occurrence: i64,
    now: i64,
) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let end = match s.count {
        Some(_) => format!("COUNT={}", s.before),
        None => format!("UNTIL={}", until_before(s, occurrence)?),
    };
    let line = doc
        .with_value(s.rule_line, &with_end(&s.rule_value, Some(&end)))
        .ok_or(NotEditable::Unreadable)?;
    doc.set(s.rule_line, Edit::Replace(line));
    share_exceptions(&mut doc, zones, s, occurrence, false)?;
    // The repeat changed: significant (RFC 5546 2.1.4).
    stamp(&mut doc, s.master, now, true);
    Ok(doc.render())
}

/// The value of a time at frame (or zone) seconds `local` written as `m`
/// was (a `DATE`, floating, UTC or in its zone).
fn value_like(m: &Moment, local: i64) -> String {
    match m.kind {
        Kind::Date => ical_date(local.div_euclid(DAY)),
        Kind::Utc => format!("{}Z", ical_local(local)),
        Kind::Floating | Kind::Zoned => ical_local(local),
    }
}

/// The end of the new series' first event: the series' length from
/// `occurrence` (whole days for an all-day series; elapsed time for a
/// timed one, so an hour stays an hour across a change of the clocks).
fn end_at(start: &Moment, end: &Moment, occurrence: i64) -> Result<i64, NotEditable> {
    if start.kind == Kind::Date || end.kind == Kind::Date {
        if start.kind != end.kind {
            return Err(NotEditable::Unreadable);
        }
        let days = end.local.div_euclid(DAY) - start.local.div_euclid(DAY);
        return Ok((occurrence.div_euclid(DAY) + days) * DAY);
    }
    if start.kind == Kind::Floating || end.kind == Kind::Floating {
        if start.kind != end.kind {
            return Err(NotEditable::Unreadable);
        }
        return Ok(occurrence + (end.local - start.local));
    }
    let s0 = instant(start.local, start.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
    let e0 = instant(end.local, end.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
    let s1 = instant(occurrence, start.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
    let e1 = s1 + (e0 - s0).max(0);
    match (end.kind, &end.tz) {
        (Kind::Zoned, Some(tz)) => to_local(e1, tz).ok_or(NotEditable::Unreadable),
        _ => Ok(e1),
    }
}

/// The series from `occurrence` on as a new item named `uid`.
#[allow(clippy::too_many_arguments)] // the item, the series and the new name
fn new_series(
    raw: &[u8],
    zones: &Zones<'_>,
    s: &Series,
    occurrence: i64,
    uid: &str,
    now: i64,
) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let uid_of = |doc: &Doc<'_>, c: usize| {
        doc.first(c, "UID")
            .and_then(|i| doc.prop(i))
            .map(|p| p.value.trim().to_owned())
    };
    // Only this event (and the time zones): anything else of the item
    // stays with the original.
    let top: Vec<usize> = (0..doc.comps.len())
        .filter(|c| doc.comps.get(*c).is_some_and(|x| x.parent == Some(0)))
        .collect();
    for c in top {
        let name = doc
            .comps
            .get(c)
            .map_or_else(String::new, |x| x.name.clone());
        let keep = name == "VTIMEZONE" || (name == "VEVENT" && uid_of(&doc, c) == s.uid);
        if !keep {
            doc.remove_comp(c);
        }
    }
    share_exceptions(&mut doc, zones, s, occurrence, true)?;
    // The start, the end and the rule of the new series.
    let m = s.master;
    let i = doc.first(m, "DTSTART").ok_or(NotEditable::Unreadable)?;
    let line = doc
        .with_value(i, &value_like(&s.start, occurrence))
        .ok_or(NotEditable::Unreadable)?;
    doc.set(i, Edit::Replace(line));
    if let Some(i) = doc.first(m, "DTEND") {
        let end = doc
            .prop(i)
            .and_then(|p| moment(p, zones))
            .ok_or(NotEditable::Unreadable)?;
        let local = end_at(&s.start, &end, occurrence)?;
        let line = doc
            .with_value(i, &value_like(&end, local))
            .ok_or(NotEditable::Unreadable)?;
        doc.set(i, Edit::Replace(line));
    }
    let left = s
        .count
        .map(|n| format!("COUNT={}", n.saturating_sub(s.before).max(1)));
    let value = match &left {
        Some(count) => with_end(&s.rule_value, Some(count)),
        None => s.rule_value.clone(),
    };
    let line = doc
        .with_value(s.rule_line, &value)
        .ok_or(NotEditable::Unreadable)?;
    doc.set(s.rule_line, Edit::Replace(line));
    // A new event: its name, stamps and version start again.
    let utc = crate::dav::xml::ical_utc(now);
    let events: Vec<usize> = doc
        .events()
        .into_iter()
        .filter(|c| {
            let kept = doc
                .comps
                .get(*c)
                .and_then(|x| doc.lines.get(x.begin))
                .is_some_and(|l| l.edit != Edit::Remove);
            kept && uid_of(&doc, *c) == s.uid
        })
        .collect();
    for c in events {
        // Not another program's state of the old series, nor its
        // reminders' identities (review L3).
        crate::calendar::transfer::drop_client_state(&mut doc, c, true);
        doc.set_or_add(c, "UID", &escape(uid));
        doc.set_or_add(c, "DTSTAMP", &utc);
        for name in ["CREATED", "LAST-MODIFIED"] {
            if doc.first(c, name).is_some() {
                doc.set_or_add(c, name, &utc);
            }
        }
        if doc.first(c, "SEQUENCE").is_some() {
            doc.set_or_add(c, "SEQUENCE", "0");
        }
    }
    Ok(doc.render())
}

/// Splits the series with key `key` of item `raw` at its occurrence at
/// frame seconds `occurrence`: the original ended before it, and a new
/// item named `uid` from it on (`now` for the stamps; `own` the account's
/// address). Nothing else is changed: the change asked for is made on the
/// new series afterwards, as an edit of the whole series
/// ([`super::apply`]), so its exceptions follow a new time.
///
/// # Errors
///
/// Why it cannot be split (see the module).
pub fn split_series(
    raw: &[u8],
    key: &str,
    occurrence: i64,
    uid: &str,
    now: i64,
    own: &str,
) -> Result<Split, NotEditable> {
    let doc = Doc::parse(raw)?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let s = series(&doc, &zones, key, occurrence, own)?;
    let shortened = shortened(raw, &zones, &s, occurrence, now)?;
    let new_series = new_series(raw, &zones, &s, occurrence, uid, now)?;
    Ok(Split {
        shortened,
        new_series,
        new_key: event_key(Some(uid), None),
    })
}

/// The first start (frame seconds) of the series with key `key` of item
/// `raw`: choosing it is choosing the whole series.
pub fn series_start(raw: &[u8], key: &str) -> Option<i64> {
    let doc = Doc::parse(raw).ok()?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let t = find_target(&doc, key).ok()?;
    if t.rid.is_some() {
        return None;
    }
    master_form(&doc, &zones, t.comp).ok().map(|(_, m)| m.local)
}

/// Whether the series with key `key` of item `raw` still has days at or
/// after frame seconds `occurrence` (its rule, or a changed day): `false`
/// once a split ended it there. `None` when it cannot be told.
pub fn still_holds(raw: &[u8], key: &str, occurrence: i64) -> Option<bool> {
    let doc = Doc::parse(raw).ok()?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let t = find_target(&doc, key).ok()?;
    let (_, start) = master_form(&doc, &zones, t.comp).ok()?;
    let changed_later = overrides_of(&doc, t.comp).into_iter().any(|o| {
        doc.first(o, "RECURRENCE-ID")
            .and_then(|i| doc.prop(i))
            .and_then(|p| moment(p, &zones))
            .is_some_and(|m| from_split(&m, &start, occurrence))
    });
    if changed_later || start.local >= occurrence {
        return Some(true);
    }
    let rules = doc.props(t.comp, "RRULE");
    let [rule_line] = rules.as_slice() else {
        return rules.is_empty().then_some(false);
    };
    let value = doc.prop(*rule_line)?.value.clone();
    let ParsedRule::Supported(rule, _) = rrule::parse(&value, |u| until(u, &start)) else {
        return None;
    };
    let budget = Budget::new(ITEM_WORK);
    let mut starts = Starts::new(&rule, start.local, None, &budget);
    if starts.by_ref().any(|s| s >= occurrence) {
        return Some(true);
    }
    (!starts.capped).then_some(false)
}

/// The fields the new series is written with: `fields` as the person asked
/// (its times from the occurrence on), `base` the series as read, `new`
/// the new series as split. A repeat left as it was keeps the new series'
/// own (its `COUNT` counts only what is left); a repeat changed in any
/// other part keeps that end too, unless the end itself was changed.
pub fn split_fields(base: &EventFields, fields: &EventFields, new: &EventFields) -> EventFields {
    let mut out = fields.clone();
    match (&base.repeat, &fields.repeat, &new.repeat) {
        (b, f, n) if b == f => out.repeat = n.clone(),
        (Repeat::Rule(b), Repeat::Rule(f), Repeat::Rule(n))
            if b.count == f.count && b.until == f.until =>
        {
            let mut rule = f.clone();
            rule.count = n.count;
            rule.until.clone_from(&n.until);
            out.repeat = Repeat::Rule(rule);
        }
        _ => {}
    }
    out
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
