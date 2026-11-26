//! Recurrence rules (`RRULE`, RFC 5545 3.3.10) read and expanded.
//!
//! Supported: `FREQ` `DAILY`, `WEEKLY`, `MONTHLY`, `YEARLY` with
//! `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` (with ordinals for monthly and
//! yearly rules), `BYMONTHDAY` (also from the end), `BYMONTH`, `BYSETPOS`
//! and `WKST`. Anything else (`HOURLY` and shorter, `BYYEARDAY`,
//! `BYWEEKNO`, `BYHOUR`, `BYMINUTE`, `BYSECOND`, a value out of range) is
//! [`ParsedRule::Unsupported`]: the event is then shown at its first
//! occurrence with a "repeats" note, never expanded wrongly.
//!
//! Expansion works on local seconds of the event's own frame (its zone, or
//! UTC, or floating) and is bounded:
//! - every period visited is paid for from a [`Budget`] shared by all the
//!   expansions of one item (when it is stored) or of one range query, and
//!   one expansion visits at most [`MAX_PERIODS`] periods;
//! - a rule without `COUNT` jumps straight to the window asked for, and
//!   stops at the first period past it ([`Starts::with_horizon`]);
//! - a run of [`empty_run_limit`] periods without a start ends the walk
//!   (`capped`: a rule that never matches costs little);
//! - `BY…` lists are sorted, without repeats, and positions or days that
//!   can never match are dropped when the rule is read (a rule left with
//!   nothing that can match is unsupported).
//!
//! Only ASCII is read: a rule holding anything else is unsupported (so no
//! slice of the text ever falls inside a character).

use std::cell::Cell;

use serde::{Deserialize, Serialize};

use super::time::{
    civil_from_days, days_from_civil, days_in_month, days_in_year, weekday, DAY, MAX_YEAR,
};

/// Most periods (days, weeks, months, years) one expansion visits.
pub const MAX_PERIODS: usize = 100_000;

/// Work (periods, a yearly one counting 12) one stored item may spend on
/// its rules when it is indexed (counting the `COUNT` series to their end
/// and checking that a rule matches at all).
pub const ITEM_WORK: u64 = 200_000;
/// Work one range query may spend on all its rows (then `truncated`).
pub const RANGE_WORK: u64 = 1_000_000;

/// Work left for a set of expansions (see the module docs).
#[derive(Debug)]
pub struct Budget {
    left: Cell<u64>,
    spent: Cell<bool>,
}

impl Budget {
    /// A budget of `work` units.
    pub fn new(work: u64) -> Self {
        Self {
            left: Cell::new(work),
            spent: Cell::new(false),
        }
    }

    /// Takes `n` units; `false` (and spent from now on) when not enough is
    /// left.
    fn take(&self, n: u64) -> bool {
        let left = self.left.get();
        if left < n {
            self.left.set(0);
            self.spent.set(true);
            false
        } else {
            self.left.set(left - n);
            true
        }
    }

    /// Whether some expansion stopped because the budget ran out.
    pub fn spent(&self) -> bool {
        self.spent.get()
    }

    /// Units not used yet.
    pub fn left(&self) -> u64 {
        self.left.get()
    }

    /// Units used so far, out of `of` (tests).
    #[cfg(test)]
    pub fn used(&self, of: u64) -> u64 {
        of - self.left.get()
    }
}

/// Most periods in a row without a start before a walk gives up (about 50
/// years: a date that comes back only on a given weekday, or the 29th of
/// February, still repeats well within it).
pub fn empty_run_limit(freq: Freq) -> usize {
    match freq {
        Freq::Daily => 18_300,
        Freq::Weekly => 2_610,
        Freq::Monthly => 600,
        Freq::Yearly => 50,
    }
}
/// Most values of one `BY…` part.
pub const MAX_BY_VALUES: usize = 64;
/// Largest `INTERVAL` read.
pub const MAX_INTERVAL: u32 = 10_000;

/// How often a rule repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// A rule WeMailIt expands. Weekdays are 0 (Monday) to 6 (Sunday).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub freq: Freq,
    pub interval: u32,
    pub count: Option<u32>,
    /// The last start allowed, in the event's frame (local seconds).
    pub until: Option<i64>,
    /// `(ordinal, weekday)`; ordinal 0 means every such weekday.
    pub by_day: Vec<(i16, u8)>,
    pub by_month_day: Vec<i8>,
    pub by_month: Vec<u8>,
    pub by_set_pos: Vec<i16>,
    pub wkst: u8,
}

/// The parts of a rule as written, for showing it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleParts {
    pub until_utc: Option<i64>,
    pub until_date: Option<i64>,
}

/// A rule read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedRule {
    Supported(Rule, RuleParts),
    Unsupported,
}

/// `MO` … `SU` → 0 … 6.
pub fn weekday_code(code: &str) -> Option<u8> {
    Some(match code {
        "MO" => 0,
        "TU" => 1,
        "WE" => 2,
        "TH" => 3,
        "FR" => 4,
        "SA" => 5,
        "SU" => 6,
        _ => return None,
    })
}

/// The `BYDAY` text of one entry (`2WE`, `-1FR`, `MO`).
pub fn by_day_text(ordinal: i16, day: u8) -> String {
    const CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    let code = CODES.get(usize::from(day)).copied().unwrap_or("MO");
    if ordinal == 0 {
        code.to_owned()
    } else {
        format!("{ordinal}{code}")
    }
}

/// A `BY…` list: at most [`MAX_BY_VALUES`] values, sorted, each once.
fn list<T: Ord>(value: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    let mut out = Vec::new();
    for part in value.split(',') {
        if out.len() >= MAX_BY_VALUES {
            return None;
        }
        out.push(parse(part.trim())?);
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// One `BYDAY` entry (`2WE`, `-1FR`, `MO`), ASCII only.
fn by_day_entry(d: &str) -> Option<(i16, u8)> {
    if !d.is_ascii() || d.len() < 2 {
        return None;
    }
    let cut = d.len() - 2;
    let (num, code) = (d.get(..cut)?, d.get(cut..)?);
    let day = weekday_code(code)?;
    let ordinal: i16 = if num.is_empty() {
        0
    } else {
        let n: i16 = num.parse().ok()?;
        if n == 0 || !(-53..=53).contains(&n) {
            return None;
        }
        n
    };
    Some((ordinal, day))
}

/// Reads an `RRULE` value. `until` turns the `UNTIL` text into the frame's
/// local seconds (and its parts for showing it).
pub fn parse(value: &str, until: impl Fn(&str) -> Option<(i64, RuleParts)>) -> ParsedRule {
    parse_inner(value, until).unwrap_or(ParsedRule::Unsupported)
}

#[allow(clippy::too_many_lines)] // one arm per rule part, kept together
fn parse_inner(
    value: &str,
    until_of: impl Fn(&str) -> Option<(i64, RuleParts)>,
) -> Option<ParsedRule> {
    // Only ASCII is read: no slice below can fall inside a character.
    if !value.is_ascii() {
        return None;
    }
    let mut freq = None;
    let mut rule = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
        by_month: Vec::new(),
        by_set_pos: Vec::new(),
        wkst: 0,
    };
    let mut parts = RuleParts::default();
    let mut seen: Vec<String> = Vec::new();
    for part in value.trim().split(';').filter(|p| !p.trim().is_empty()) {
        let (k, v) = part.split_once('=')?;
        let k = k.trim().to_ascii_uppercase();
        let v = v.trim().to_ascii_uppercase();
        if seen.contains(&k) || seen.len() > 16 {
            return None;
        }
        seen.push(k.clone());
        match k.as_str() {
            "FREQ" => {
                freq = Some(match v.as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return Some(ParsedRule::Unsupported),
                });
            }
            "INTERVAL" => {
                let n: u32 = v.parse().ok()?;
                if n == 0 || n > MAX_INTERVAL {
                    return None;
                }
                rule.interval = n;
            }
            "COUNT" => {
                let n: u32 = v.parse().ok()?;
                if n == 0 {
                    return None;
                }
                rule.count = Some(n);
            }
            "UNTIL" => {
                let (local, p) = until_of(&v)?;
                rule.until = Some(local);
                parts = p;
            }
            "BYDAY" => rule.by_day = list(&v, by_day_entry)?,
            "BYMONTHDAY" => {
                rule.by_month_day = list(&v, |d| {
                    let n: i8 = d.parse().ok()?;
                    (n != 0 && (-31..=31).contains(&n)).then_some(n)
                })?;
            }
            "BYMONTH" => {
                rule.by_month = list(&v, |d| {
                    let n: u8 = d.parse().ok()?;
                    (1..=12).contains(&n).then_some(n)
                })?;
            }
            "BYSETPOS" => {
                rule.by_set_pos = list(&v, |d| {
                    let n: i16 = d.parse().ok()?;
                    (n != 0 && (-366..=366).contains(&n)).then_some(n)
                })?;
            }
            "WKST" => rule.wkst = weekday_code(&v)?,
            // Unknown or unsupported parts: not expanded.
            _ => return None,
        }
    }
    rule.freq = freq?;
    if rule.count.is_some() && rule.until.is_some() {
        return None;
    }
    // Ordinals only mean something for monthly and yearly rules.
    let ordinals = rule.by_day.iter().any(|(n, _)| *n != 0);
    if ordinals && !matches!(rule.freq, Freq::Monthly | Freq::Yearly) {
        return None;
    }
    if ordinals && rule.freq == Freq::Monthly && rule.by_day.iter().any(|(n, _)| n.abs() > 5) {
        return None;
    }
    if rule.freq == Freq::Weekly && !rule.by_month_day.is_empty() {
        return None;
    }
    // Positions past the largest set of a period never pick anything.
    if !rule.by_set_pos.is_empty() {
        let most: i16 = match rule.freq {
            Freq::Daily => 1,
            Freq::Weekly => 7,
            Freq::Monthly => 31,
            Freq::Yearly => 366,
        };
        rule.by_set_pos.retain(|p| p.abs() <= most);
        if rule.by_set_pos.is_empty() {
            return None;
        }
    }
    // Days of the month that none of the months has (the 30th of February).
    if !rule.by_month.is_empty() && !rule.by_month_day.is_empty() {
        let any = rule.by_month.iter().any(|m| {
            let dim = days_in_month(2000, u32::from(*m));
            rule.by_month_day
                .iter()
                .any(|d| resolve_month_day(*d, dim).is_some())
        });
        if !any {
            return None;
        }
    }
    Some(ParsedRule::Supported(rule, parts))
}

/// Months since year 0 of day number `days`.
fn month_index(days: i64) -> i64 {
    let (y, m, _) = civil_from_days(days);
    i64::from(y) * 12 + i64::from(m) - 1
}

/// The starts of `rule` for an event starting at `start` (local seconds),
/// in order, the start itself first. Bounded by [`MAX_PERIODS`], the
/// [`Budget`] and [`empty_run_limit`].
pub struct Starts<'a> {
    rule: &'a Rule,
    budget: &'a Budget,
    start: i64,
    time: i64,
    start_day: i64,
    /// Next period to visit.
    period: i64,
    visited: usize,
    /// Periods in a row without a start.
    empty_run: usize,
    /// No period beginning after this day is visited.
    horizon_day: Option<i64>,
    /// Starts of the current period not given out yet (ascending).
    pending: Vec<i64>,
    next_pending: usize,
    emitted: u32,
    started: bool,
    done: bool,
    /// A limit (periods, budget, a run without starts) ended the walk:
    /// more might follow.
    pub capped: bool,
}

impl<'a> Starts<'a> {
    /// Starts from the first one. `skip_to` (local seconds) lets a rule
    /// without `COUNT` begin at the period before it instead of the first.
    /// Every period visited is paid for from `budget`.
    pub fn new(rule: &'a Rule, start: i64, skip_to: Option<i64>, budget: &'a Budget) -> Self {
        let start_day = start.div_euclid(DAY);
        let mut s = Self {
            rule,
            budget,
            start,
            time: start.rem_euclid(DAY),
            start_day,
            period: 0,
            visited: 0,
            empty_run: 0,
            horizon_day: None,
            pending: Vec::new(),
            next_pending: 0,
            emitted: 0,
            started: false,
            done: false,
            capped: false,
        };
        if let (Some(target), None) = (skip_to, rule.count) {
            let target_day = target.div_euclid(DAY);
            let interval = i64::from(rule.interval);
            let periods = match rule.freq {
                Freq::Daily => (target_day - start_day).div_euclid(interval),
                Freq::Weekly => (target_day - start_day).div_euclid(7 * interval),
                Freq::Monthly => {
                    (month_index(target_day) - month_index(start_day)).div_euclid(interval)
                }
                Freq::Yearly => {
                    let (ty, _, _) = civil_from_days(target_day);
                    let (sy, _, _) = civil_from_days(start_day);
                    (i64::from(ty) - i64::from(sy)).div_euclid(interval)
                }
            };
            // One period earlier, so nothing in the target's period is lost.
            s.period = (periods - 1).max(0);
            if s.period > 0 {
                s.started = true;
            }
        }
        s
    }

    /// Stops at the first period that begins after `local` (local
    /// seconds): nothing later is wanted, so a rule that matches nothing
    /// near the window costs only the window's periods.
    #[must_use]
    pub fn with_horizon(mut self, local: i64) -> Self {
        self.horizon_day = Some(local.div_euclid(DAY));
        self
    }

    /// The first day of period `k` (for the horizon).
    fn period_first_day(&self, k: i64) -> Option<i64> {
        let r = self.rule;
        let interval = i64::from(r.interval);
        let steps = k.checked_mul(interval)?;
        Some(match r.freq {
            Freq::Daily => self.start_day.checked_add(steps)?,
            Freq::Weekly => {
                let offset = (i64::from(weekday(self.start_day)) - i64::from(r.wkst)).rem_euclid(7);
                (self.start_day - offset).checked_add(steps.checked_mul(7)?)?
            }
            Freq::Monthly => {
                let (sy, sm, _) = civil_from_days(self.start_day);
                let index = (i64::from(sy) * 12 + i64::from(sm) - 1).checked_add(steps)?;
                let y = i32::try_from(index.div_euclid(12)).ok()?;
                let m = u32::try_from(index.rem_euclid(12) + 1).ok()?;
                days_from_civil(y, m, 1)?
            }
            Freq::Yearly => {
                let (sy, _, _) = civil_from_days(self.start_day);
                let y = i32::try_from(i64::from(sy).checked_add(steps)?).ok()?;
                days_from_civil(y, 1, 1)?
            }
        })
    }

    /// The days (day numbers, ascending) of period `k`, before `BYSETPOS`.
    #[allow(clippy::many_single_char_names)] // y, m, d: civil date parts
    fn period_days(&self, k: i64) -> Option<Vec<i64>> {
        let r = self.rule;
        let interval = i64::from(r.interval);
        let (sy, sm, sd) = civil_from_days(self.start_day);
        let month_ok =
            |m: u32| r.by_month.is_empty() || r.by_month.iter().any(|b| u32::from(*b) == m);
        let mut days: Vec<i64> = Vec::new();
        match r.freq {
            Freq::Daily => {
                let day = self.start_day.checked_add(k.checked_mul(interval)?)?;
                let (y, m, d) = civil_from_days(day);
                if y > MAX_YEAR {
                    return None;
                }
                let dim = days_in_month(y, m);
                let wd = weekday(day);
                let md_ok = r.by_month_day.is_empty()
                    || r.by_month_day
                        .iter()
                        .any(|b| resolve_month_day(*b, dim) == Some(d));
                let wd_ok = r.by_day.is_empty() || r.by_day.iter().any(|(_, w)| *w == wd);
                if month_ok(m) && md_ok && wd_ok {
                    days.push(day);
                }
            }
            Freq::Weekly => {
                let offset = (i64::from(weekday(self.start_day)) - i64::from(r.wkst)).rem_euclid(7);
                let week = self.start_day - offset + k.checked_mul(7 * interval)?;
                let (y, _, _) = civil_from_days(week);
                if y > MAX_YEAR {
                    return None;
                }
                for i in 0..7 {
                    let day = week + i;
                    let wd = weekday(day);
                    let wanted = if r.by_day.is_empty() {
                        wd == weekday(self.start_day)
                    } else {
                        r.by_day.iter().any(|(_, w)| *w == wd)
                    };
                    let (_, m, _) = civil_from_days(day);
                    if wanted && month_ok(m) {
                        days.push(day);
                    }
                }
            }
            Freq::Monthly => {
                let index = i64::from(sy) * 12 + i64::from(sm) - 1 + k.checked_mul(interval)?;
                let y = i32::try_from(index.div_euclid(12)).ok()?;
                let m = u32::try_from(index.rem_euclid(12) + 1).ok()?;
                if y > MAX_YEAR {
                    return None;
                }
                if month_ok(m) {
                    self.month_days(y, m, sd, &mut days);
                }
            }
            Freq::Yearly => {
                let y = i32::try_from(i64::from(sy).checked_add(k.checked_mul(interval)?)?).ok()?;
                if y > MAX_YEAR {
                    return None;
                }
                if !r.by_month.is_empty() {
                    for m in 1..=12u32 {
                        if month_ok(m) {
                            self.month_days(y, m, sd, &mut days);
                        }
                    }
                } else if !r.by_day.is_empty() && r.by_month_day.is_empty() {
                    year_weekdays(y, &r.by_day, &mut days);
                } else if !r.by_month_day.is_empty() {
                    for m in 1..=12u32 {
                        self.month_days(y, m, sd, &mut days);
                    }
                } else if let Some(day) = days_from_civil(y, sm, sd) {
                    days.push(day);
                }
            }
        }
        days.sort_unstable();
        days.dedup();
        Some(days)
    }

    /// The days of month `m` of `y` the rule picks (`BYMONTHDAY` and
    /// `BYDAY` within the month, or the start's day of month).
    #[allow(clippy::similar_names, clippy::many_single_char_names)] // RFC 5545 and civil-date names
    fn month_days(&self, y: i32, m: u32, start_dom: u32, out: &mut Vec<i64>) {
        // Days as bits (1 to 31): the cost is linear in the BY lists, with
        // no allocation per month.
        let r = self.rule;
        let dim = days_in_month(y, m);
        let Some(first) = days_from_civil(y, m, 1) else {
            return;
        };
        let bit = |d: i64| -> u64 {
            if (1..=31).contains(&d) {
                1u64 << d
            } else {
                0
            }
        };
        let mut by_md: u64 = 0;
        for b in &r.by_month_day {
            if let Some(d) = resolve_month_day(*b, dim) {
                by_md |= bit(i64::from(d));
            }
        }
        let mut by_wd: u64 = 0;
        for (ordinal, wd) in &r.by_day {
            let first_wd = (i64::from(*wd) - i64::from(weekday(first))).rem_euclid(7);
            let count = (i64::from(dim) - 1 - first_wd) / 7 + 1;
            match *ordinal {
                0 => {
                    for i in 0..count {
                        by_wd |= bit(first_wd + 7 * i + 1);
                    }
                }
                n => {
                    let i = if n > 0 {
                        i64::from(n) - 1
                    } else {
                        count + i64::from(n)
                    };
                    if (0..count).contains(&i) {
                        by_wd |= bit(first_wd + 7 * i + 1);
                    }
                }
            }
        }
        let chosen = match (r.by_month_day.is_empty(), r.by_day.is_empty()) {
            (false, false) => by_md & by_wd,
            (false, true) => by_md,
            (true, false) => by_wd,
            (true, true) if start_dom <= dim => bit(i64::from(start_dom)),
            (true, true) => 0,
        };
        for d in 1..=i64::from(dim) {
            if chosen & bit(d) != 0 {
                out.push(first + d - 1);
            }
        }
    }

    /// Fills `pending` with the next period that has starts. `false` once
    /// there are none (the end of the rule or the period limit).
    fn fill(&mut self) -> bool {
        // A yearly period may look at every month.
        let cost = if self.rule.freq == Freq::Yearly {
            12
        } else {
            1
        };
        let empty_limit = empty_run_limit(self.rule.freq);
        while self.visited < MAX_PERIODS {
            if self.empty_run >= empty_limit || !self.budget.take(cost) {
                break;
            }
            let k = self.period;
            if let Some(horizon) = self.horizon_day {
                if self.period_first_day(k).is_none_or(|d| d > horizon) {
                    return false;
                }
            }
            self.period += 1;
            self.visited += 1;
            let Some(mut days) = self.period_days(k) else {
                return false;
            };
            if !self.rule.by_set_pos.is_empty() {
                let n = days.len();
                let mut picked: Vec<i64> = self
                    .rule
                    .by_set_pos
                    .iter()
                    .filter_map(|p| {
                        let i = if *p > 0 {
                            usize::try_from(*p - 1).ok()?
                        } else {
                            n.checked_sub(usize::try_from(-*p).ok()?)?
                        };
                        days.get(i).copied()
                    })
                    .collect();
                picked.sort_unstable();
                picked.dedup();
                days = picked;
            }
            self.pending = days
                .into_iter()
                .filter_map(|d| d.checked_mul(DAY)?.checked_add(self.time))
                .filter(|t| *t > self.start)
                .collect();
            self.next_pending = 0;
            if !self.pending.is_empty() {
                self.empty_run = 0;
                return true;
            }
            self.empty_run += 1;
        }
        self.capped = true;
        false
    }
}

impl Iterator for Starts<'_> {
    type Item = i64;

    fn next(&mut self) -> Option<i64> {
        if self.done {
            return None;
        }
        let next = if self.started {
            if self.next_pending >= self.pending.len() && !self.fill() {
                self.done = true;
                return None;
            }
            let t = self.pending[self.next_pending];
            self.next_pending += 1;
            t
        } else {
            self.started = true;
            self.start
        };
        if self.rule.until.is_some_and(|u| next > u) && next != self.start {
            self.done = true;
            return None;
        }
        self.emitted += 1;
        if self.rule.count.is_some_and(|c| self.emitted > c) {
            self.done = true;
            return None;
        }
        Some(next)
    }
}

/// Day of month of a `BYMONTHDAY` value (negative from the end).
fn resolve_month_day(value: i8, dim: u32) -> Option<u32> {
    let dim = i32::try_from(dim).ok()?;
    let v = i32::from(value);
    let d = if v > 0 { v } else { dim + 1 + v };
    (1..=dim)
        .contains(&d)
        .then(|| u32::try_from(d).ok())
        .flatten()
}

/// The weekdays of year `y` a yearly `BYDAY` picks (ordinals over the year).
fn year_weekdays(y: i32, by_day: &[(i16, u8)], out: &mut Vec<i64>) {
    let Some(first) = days_from_civil(y, 1, 1) else {
        return;
    };
    let diy = i64::from(days_in_year(y));
    for (ordinal, wd) in by_day {
        let first_wd = (i64::from(*wd) - i64::from(weekday(first))).rem_euclid(7);
        let count = (diy - 1 - first_wd) / 7 + 1;
        let picks: Vec<i64> = match *ordinal {
            0 => (0..count).collect(),
            n if n > 0 => vec![i64::from(n) - 1],
            n => vec![count + i64::from(n)],
        };
        for i in picks {
            if (0..count).contains(&i) {
                out.push(first + first_wd + 7 * i);
            }
        }
    }
}
