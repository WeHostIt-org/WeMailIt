//! Events read from an item into index rows (once, when the item is
//! stored), and the occurrences of an index row in a range.
//!
//! Times are kept in the event's own frame: local seconds of its zone
//! ([`Kind::Zoned`]), UTC seconds ([`Kind::Utc`]), local seconds read in
//! the viewer's zone ([`Kind::Floating`]) or the local midnight of a day
//! ([`Kind::Date`], all-day). A recurrence is expanded in that frame, so a
//! weekly 09:00 meeting stays at 09:00 across a change of the clocks.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use super::ical::{self, unescape_text, Component, Property, Unreadable};
use super::rrule::{self, Budget, ParsedRule, Rule, RuleParts, Starts, ITEM_WORK, RANGE_WORK};
use super::time::{
    date_text, parse_date, parse_date_time, parse_duration, to_instant, to_local, DAY,
};
use super::tz::{self, ZoneSpec};
use super::{
    EventStatus, Frequency, PartStat, Person, Role, RuleSummary, MAX_ATTENDEES, MAX_DATES,
    MAX_DESCRIPTION_CHARS, MAX_EVENTS_PER_ITEM, MAX_SUMMARY_CHARS,
};
use crate::contacts::vcard::{clean_line, clean_multiline, usable_address};

/// How far floating and all-day spans are widened either side (the
/// widest offsets from UTC are -12 and +14 hours).
pub(crate) const FLOATING_MARGIN: i64 = 15 * 3600;

/// Most bytes of one row's `data` (what a range reads). An event past it
/// keeps its first occurrence only, without its date lists (shown as a
/// rule WeMailIt cannot expand), so a range never loads fat rows.
pub(crate) const MAX_ROW_DATA_BYTES: usize = 32 * 1024;

/// Most distinct `TZID`s of one item resolved (the rest read as floating).
const MAX_TZIDS: usize = 50;

/// The time zones of one item: each `TZID` resolved once (with its
/// `VTIMEZONE`, when it has one), however many values name it.
pub(crate) struct Zones<'a> {
    components: Vec<&'a Component>,
    cache: RefCell<HashMap<String, Option<(ZoneSpec, TimeZone)>>>,
}

impl<'a> Zones<'a> {
    pub(crate) fn new(components: Vec<&'a Component>) -> Self {
        Self {
            components,
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn resolve(&self, tzid: &str) -> Option<(ZoneSpec, TimeZone)> {
        if let Some(hit) = self.cache.borrow().get(tzid) {
            return hit.clone();
        }
        if tzid.len() > 4 * tz::MAX_TZID_CHARS || self.cache.borrow().len() >= MAX_TZIDS {
            return None;
        }
        let resolved =
            tz::resolve(tzid, &self.components).and_then(|z| z.time_zone().map(|t| (z, t)));
        self.cache
            .borrow_mut()
            .insert(tzid.to_owned(), resolved.clone());
        resolved
    }
}

/// The frame of an event's times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Date,
    Floating,
    Utc,
    Zoned,
}

/// A time read from a property: its frame, local seconds in it, its zone
/// (with the zone itself, built once per item).
#[derive(Debug, Clone)]
pub(crate) struct Moment {
    pub kind: Kind,
    pub local: i64,
    pub zone: Option<ZoneSpec>,
    pub tz: Option<TimeZone>,
}

impl Moment {
    /// The instant, with floating times read as UTC.
    pub(crate) fn instant_or_local(&self) -> i64 {
        match (&self.kind, &self.tz) {
            (Kind::Zoned, Some(tz)) => to_instant(self.local, tz).unwrap_or(self.local),
            _ => self.local,
        }
    }
}

/// What a range needs of one event (the `data` column).
#[allow(clippy::struct_excessive_bools)] // one flag per fact the range shows
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Indexed {
    #[serde(rename = "s")]
    pub summary: String,
    #[serde(rename = "l")]
    pub location: String,
    #[serde(rename = "st", default)]
    pub status: EventStatus,
    #[serde(rename = "f", default)]
    pub free: bool,
    #[serde(rename = "k")]
    pub kind: Kind,
    /// Start in the frame (local seconds; all-day: the day's midnight).
    #[serde(rename = "t")]
    pub start: i64,
    #[serde(rename = "z", default)]
    pub zone: Option<ZoneSpec>,
    #[serde(rename = "dd", default)]
    pub dur_days: i64,
    #[serde(rename = "ds", default)]
    pub dur_secs: i64,
    #[serde(rename = "r", default)]
    pub rule: Option<Rule>,
    #[serde(rename = "ru", default)]
    pub rule_unsupported: bool,
    /// The series' last start in the frame, when it is known (a `COUNT`
    /// series counted once when stored, or a rule that never repeats):
    /// ranges then stop there instead of counting from the first.
    #[serde(rename = "le", default)]
    pub last: Option<i64>,
    /// Extra starts (`RDATE`), in the frame.
    #[serde(rename = "rd", default)]
    pub rdates: Vec<i64>,
    /// Removed starts (`EXDATE`), in the frame (sorted).
    #[serde(rename = "ex", default)]
    pub exdates: Vec<i64>,
    /// Removed days (`EXDATE;VALUE=DATE` of a timed series), day numbers
    /// (sorted).
    #[serde(rename = "exd", default)]
    pub exdate_days: Vec<i64>,
    /// Starts replaced by a changed occurrence in the same item (sorted).
    #[serde(rename = "ov", default)]
    pub overridden: Vec<i64>,
    /// Part of a series (also a changed occurrence).
    #[serde(rename = "rp", default)]
    pub repeats: bool,
    /// A changed occurrence; its original start in the series' frame.
    #[serde(rename = "rid", default)]
    pub recurrence_key: Option<i64>,
    /// Its reminders (`VALARM` that show or sound, not mail ones): seconds
    /// from each occurrence's start (negative: before), at most
    /// [`MAX_ALARMS`], sorted.
    #[serde(rename = "al", default, skip_serializing_if = "Vec::is_empty")]
    pub alarms: Vec<i64>,
    /// A meeting: its organizer's address (lower case).
    #[serde(rename = "o", default, skip_serializing_if = "Option::is_none")]
    pub organizer: Option<String>,
    /// A meeting: each invited person's address (lower case) and answer
    /// (`a` accepted, `t` tentative, `d` declined, `n` not yet, `o`
    /// other), at most [`MAX_ATTENDEES`].
    #[serde(rename = "pp", default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<(String, char)>,
    /// A meeting: the answers of the people invited after the first
    /// [`MAX_ATTENDEES`], nine characters each (the first eight hex digits
    /// of the SHA-256 of the address in lower case, then the answer code),
    /// at most [`MAX_MORE_ANSWERS`]: the account's own answer is found
    /// however far down the list it is.
    #[serde(rename = "px", default, skip_serializing_if = "String::is_empty")]
    pub more_answers: String,
    /// More people are invited than the index keeps answers for.
    #[serde(rename = "pm", default, skip_serializing_if = "std::ops::Not::not")]
    pub answers_cut: bool,
    /// Someone else's meeting whose answers WeMailIt sends (`SCHEDULE-AGENT=CLIENT`
    /// on its organizer, RFC 6638), not the calendar server.
    #[serde(rename = "sc", default, skip_serializing_if = "std::ops::Not::not")]
    pub client_replies: bool,
}

impl Indexed {
    /// The answer of the account (one of `own`, lower case) to someone
    /// else's meeting; `None` for its own events and meetings, and when it
    /// is not among the people invited.
    pub(crate) fn my_answer(&self, own: &[String]) -> Option<PartStat> {
        let organizer = self.organizer.as_ref()?;
        if own.iter().any(|o| o == organizer) {
            return None;
        }
        let code = self
            .answers
            .iter()
            .find(|(a, _)| own.contains(a))
            .map(|(_, c)| *c)
            .or_else(|| own.iter().find_map(|o| self.more_answer(o)))?;
        Some(match code {
            't' => PartStat::Tentative,
            'd' => PartStat::Declined,
            'n' => PartStat::NeedsAction,
            _ => PartStat::Accepted,
        })
    }

    /// What the event is to the account (one of `own`, lower case).
    pub(crate) fn role(&self, own: &[String]) -> super::MeetingRole {
        match &self.organizer {
            Some(o) if own.contains(o) => {
                if self.answers.iter().any(|(a, _)| !own.contains(a)) {
                    super::MeetingRole::Organizer
                } else {
                    super::MeetingRole::None
                }
            }
            Some(_) => super::MeetingRole::Attendee,
            None => super::MeetingRole::None,
        }
    }

    /// A meeting the account declined (left out of ranges and reminders
    /// unless declined ones are asked for).
    pub(crate) fn declined_by(&self, own: &[String]) -> bool {
        self.my_answer(own) == Some(PartStat::Declined)
    }

    /// The answer code of `address` (lower case) among the people after the
    /// first [`MAX_ATTENDEES`].
    pub(crate) fn more_answer(&self, address: &str) -> Option<char> {
        let tag = answer_tag(address);
        self.more_answers
            .as_bytes()
            .chunks(9)
            .find(|c| c.len() == 9 && c[..8] == *tag.as_bytes())
            .map(|c| char::from(c[8]))
    }

    /// Every answer code the index keeps (the first people and the rest),
    /// the organizer's left out.
    pub(crate) fn answer_codes(&self) -> Vec<char> {
        let organizer_tag = self.organizer.as_deref().map(answer_tag);
        let mut out: Vec<char> = self
            .answers
            .iter()
            .filter(|(a, _)| self.organizer.as_ref() != Some(a))
            .map(|(_, c)| *c)
            .collect();
        out.extend(
            self.more_answers
                .as_bytes()
                .chunks(9)
                .filter(|c| {
                    c.len() == 9 && organizer_tag.as_deref().map(str::as_bytes) != Some(&c[..8])
                })
                .map(|c| char::from(c[8])),
        );
        out
    }
}

/// Most answers kept beyond the first [`MAX_ATTENDEES`] (about 22 KiB).
pub(crate) const MAX_MORE_ANSWERS: usize = 2_500;

/// The tag of an address in [`Indexed::more_answers`].
fn answer_tag(address: &str) -> String {
    use std::fmt::Write as _;
    let digest = ring::digest::digest(&ring::digest::SHA256, address.as_bytes());
    let mut out = String::with_capacity(8);
    for b in digest.as_ref().iter().take(4) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The answer code of an `ATTENDEE` line.
fn answer_code_of(p: &Property) -> char {
    match p
        .param("PARTSTAT")
        .map_or("NEEDS-ACTION", str::trim)
        .to_ascii_uppercase()
        .as_str()
    {
        "ACCEPTED" => 'a',
        "TENTATIVE" => 't',
        "DECLINED" => 'd',
        "NEEDS-ACTION" => 'n',
        _ => 'o',
    }
}

/// Most reminders of one event kept in the index.
pub(crate) const MAX_ALARMS: usize = 8;

/// Most seconds a reminder may be from its occurrence's start (either way)
/// to be kept: four weeks.
pub(crate) const MAX_ALARM_OFFSET: i64 = 28 * DAY;

/// The reminders of `v` (seconds from the start, sorted): its `VALARM`s
/// with `ACTION` `DISPLAY` or `AUDIO` (or none given) and a `TRIGGER` that
/// is a duration (from the start, or from the end with
/// `RELATED=END`: `length` added) or, for an event that does not repeat, a
/// time (`start` the event's start instant).
pub(crate) fn alarms_of(v: &Component, length: i64, start: Option<i64>) -> Vec<i64> {
    let mut out = Vec::new();
    for alarm in v.children.iter().filter(|c| c.name == "VALARM").take(50) {
        let shows = alarm.first("ACTION").is_none_or(|a| {
            matches!(
                a.value.trim().to_ascii_uppercase().as_str(),
                "DISPLAY" | "AUDIO"
            )
        });
        let Some(trigger) = alarm.first("TRIGGER") else {
            continue;
        };
        if !shows {
            continue;
        }
        let absolute = trigger
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE-TIME"));
        let offset = if absolute {
            match (start, parse_date_time(trigger.value.trim())) {
                (Some(start), Some((at, true))) => at - start,
                _ => continue,
            }
        } else {
            let Some((d, s)) = parse_duration(&trigger.value) else {
                continue;
            };
            let from_end = trigger
                .param("RELATED")
                .is_some_and(|r| r.eq_ignore_ascii_case("END"));
            d * DAY + s + if from_end { length } else { 0 }
        };
        if offset.abs() <= MAX_ALARM_OFFSET && out.len() < MAX_ALARMS {
            out.push(offset);
        }
    }
    sorted(out)
}

/// One attendee or the organizer as the index keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredPerson {
    #[serde(rename = "n", default)]
    pub name: Option<String>,
    #[serde(rename = "a", default)]
    pub address: Option<String>,
    #[serde(rename = "p", default)]
    pub status: Option<PartStat>,
    #[serde(rename = "r", default)]
    pub role: Option<Role>,
}

/// What the details need of one event (the `details` column).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(crate) struct Details {
    #[serde(rename = "d", default)]
    pub description: String,
    #[serde(rename = "o", default)]
    pub organizer: Option<StoredPerson>,
    #[serde(rename = "a", default)]
    pub attendees: Vec<StoredPerson>,
    #[serde(rename = "am", default)]
    pub attendees_more: u32,
    /// The series' rule (a changed occurrence: its series').
    #[serde(rename = "r", default)]
    pub rule: Option<Rule>,
    #[serde(rename = "rp", default)]
    pub rule_parts: Option<RuleParts>,
    #[serde(rename = "ru", default)]
    pub rule_unsupported: bool,
    #[serde(rename = "x", default)]
    pub exceptions: u32,
    /// A changed occurrence: when it was to start (Unix seconds; floating
    /// ones as if in UTC).
    #[serde(rename = "os", default)]
    pub original_start: Option<i64>,
    /// A changed occurrence of a floating series (`YYYY-MM-DDTHH:MM:SS`)
    /// or of an all-day one (`YYYY-MM-DD`): when it was to start, as
    /// written (no zone).
    #[serde(rename = "ol", default)]
    pub original_start_local: Option<String>,
}

/// One index row of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexRow {
    /// The event within its item (a digest of its `UID` and
    /// `RECURRENCE-ID`): a row that keeps its key when the item changes
    /// keeps its id.
    pub key: String,
    pub span_start: i64,
    pub span_end: i64,
    pub data: String,
    pub details: String,
}

impl IndexRow {
    /// Bytes the row takes, counted toward the DAV storage caps.
    pub fn stored_bytes(&self) -> usize {
        self.key.len() + self.data.len() + self.details.len() + 64
    }
}

/// [`index_rows`], with a panic in the reading (a fault WeMailIt does not
/// know of) turned into [`Unreadable::Broken`]: the item is then stored
/// raw without index rows, and nothing else is affected.
pub(crate) fn index_rows_guarded(raw: &[u8]) -> Result<Vec<IndexRow>, Unreadable> {
    std::panic::catch_unwind(|| index_rows(raw)).unwrap_or_else(|_| {
        tracing::warn!("a calendar item could not be read (reading stopped); kept without events");
        Err(Unreadable::Broken)
    })
}

/// The key of an event of an item: its `UID` and `RECURRENCE-ID` (value and
/// zone), digested, so it is short whatever the item holds.
pub(crate) fn event_key(uid: Option<&str>, rid: Option<&Property>) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    text.push_str(uid.unwrap_or_default());
    text.push('\0');
    if let Some(p) = rid {
        text.push_str(p.param("TZID").unwrap_or_default());
        text.push('\0');
        text.push_str(p.value.trim());
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let mut out = String::with_capacity(32);
    for b in digest.as_ref().iter().take(16) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `YYYY-MM-DDTHH:MM:SS` of local seconds (no zone).
pub(crate) fn local_text(local: i64) -> String {
    let secs = local.rem_euclid(DAY);
    format!(
        "{}T{:02}:{:02}:{:02}",
        date_text(local.div_euclid(DAY)),
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
}

/// Settles a series' rule once, when it is stored, from `budget`: a `COUNT`
/// series is counted to its last start (kept in [`Indexed::last`]); a rule
/// without an end is checked to repeat at all. A rule that cannot be
/// counted or never gives a second start within the limits is shown at its
/// first occurrence only (unsupported).
fn settle_rule(ev: &mut Indexed, budget: &Budget) {
    let Some(rule) = ev.rule.clone() else {
        return;
    };
    if rule.until.is_some() {
        // Bounded by its end; a range stops at its window either way.
        return;
    }
    let mut starts = Starts::new(&rule, ev.start, None, budget);
    if rule.count.is_some() {
        let mut last = ev.start;
        for s in starts.by_ref() {
            last = s;
        }
        if starts.capped {
            give_up_rule(ev);
        } else {
            ev.last = Some(last);
        }
    } else if starts.by_ref().nth(1).is_none() {
        if starts.capped {
            give_up_rule(ev);
        } else {
            ev.last = Some(ev.start);
        }
    }
}

/// The series is shown at its first occurrence only.
fn give_up_rule(ev: &mut Indexed) {
    ev.rule = None;
    ev.last = None;
    ev.rule_unsupported = true;
}

/// `values` sorted, without repeats.
fn sorted(mut values: Vec<i64>) -> Vec<i64> {
    values.sort_unstable();
    values.dedup();
    values
}

/// The index rows of an item (every event of it, at most
/// [`MAX_EVENTS_PER_ITEM`]).
///
/// # Errors
///
/// [`Unreadable`] when it is not readable iCalendar or holds no event.
#[allow(clippy::too_many_lines)] // one pass over the item, kept together
pub(crate) fn index_rows(raw: &[u8]) -> Result<Vec<IndexRow>, Unreadable> {
    let calendar = ical::parse(raw)?;
    let zones = Zones::new(
        calendar
            .children
            .iter()
            .filter(|c| c.name == "VTIMEZONE")
            .take(50)
            .collect(),
    );
    let vevents: Vec<&Component> = calendar
        .children
        .iter()
        .filter(|c| c.name == "VEVENT")
        .take(MAX_EVENTS_PER_ITEM)
        .collect();
    // One budget for every rule of the item.
    let budget = Budget::new(ITEM_WORK);
    let mut events: Vec<(Option<String>, Option<Moment>, Event, String)> = Vec::new();
    for v in vevents {
        if let Some(mut event) = read_event(v, &zones) {
            let uid = v.first("UID").map(|p| p.value.trim().to_owned());
            let rid_prop = v.first("RECURRENCE-ID");
            let rid = rid_prop.and_then(|p| moment(p, &zones));
            let key = event_key(uid.as_deref(), rid_prop);
            if rid.is_none() {
                settle_rule(&mut event.indexed, &budget);
                event.details.rule_unsupported |= event.indexed.rule_unsupported;
            }
            events.push((uid, rid, event, key));
        }
    }
    if events.is_empty() {
        return Err(Unreadable::NoEvent);
    }
    // Changed occurrences of each series, in the series' frame.
    let mut rows: Vec<IndexRow> = Vec::new();
    let masters: Vec<usize> = (0..events.len())
        .filter(|i| events[*i].1.is_none())
        .collect();
    for (i, (uid, rid, ev, key)) in events.iter().enumerate() {
        let master = rid.as_ref().and_then(|_| {
            masters
                .iter()
                .copied()
                .find(|m| events.get(*m).is_some_and(|e| e.0 == *uid))
                .and_then(|m| events.get(m))
                .map(|e| &e.2)
        });
        let mut indexed = ev.indexed.clone();
        let mut details = ev.details.clone();
        if let Some(rid) = rid {
            if let Some(master) = master {
                indexed.repeats = true;
                indexed.recurrence_key = Some(to_frame(
                    rid,
                    master.indexed.kind,
                    master.indexed.zone.as_ref(),
                    master.frame_tz.as_ref(),
                ));
                details.rule.clone_from(&master.details.rule);
                details.rule_parts.clone_from(&master.details.rule_parts);
                details.rule_unsupported = master.details.rule_unsupported;
                details.original_start = Some(rid.instant_or_local());
                details.original_start_local = match rid.kind {
                    Kind::Floating => Some(local_text(rid.local)),
                    Kind::Date => Some(date_text(rid.local.div_euclid(DAY))),
                    Kind::Utc | Kind::Zoned => None,
                };
            }
            // A changed occurrence never repeats by itself.
            indexed.rule = None;
            indexed.rule_unsupported = false;
            indexed.last = None;
            indexed.rdates.clear();
        } else {
            indexed.overridden = sorted(
                events
                    .iter()
                    .filter(|(u, r, _, _)| r.is_some() && u == uid)
                    .filter_map(|(_, r, _, _)| r.as_ref())
                    .map(|r| {
                        to_frame(
                            r,
                            ev.indexed.kind,
                            ev.indexed.zone.as_ref(),
                            ev.frame_tz.as_ref(),
                        )
                    })
                    .take(MAX_DATES)
                    .collect(),
            );
        }
        let mut data = serde_json::to_string(&indexed).map_err(|_| Unreadable::TooLarge)?;
        if data.len() > MAX_ROW_DATA_BYTES && !indexed.more_answers.is_empty() {
            // The answers of a very large meeting go first, never its dates.
            indexed.more_answers = String::new();
            indexed.answers_cut = true;
            data = serde_json::to_string(&indexed).map_err(|_| Unreadable::TooLarge)?;
        }
        if data.len() > MAX_ROW_DATA_BYTES {
            // Too many dates to keep: its first occurrence only.
            if indexed.rule.is_some() || !indexed.rdates.is_empty() {
                indexed.rule_unsupported = true;
                details.rule_unsupported = true;
            }
            indexed.rule = None;
            indexed.last = None;
            indexed.rdates = Vec::new();
            indexed.exdates = Vec::new();
            indexed.exdate_days = Vec::new();
            indexed.overridden = Vec::new();
            data = serde_json::to_string(&indexed).map_err(|_| Unreadable::TooLarge)?;
        }
        let (span_start, span_end) = span(&indexed);
        let details = serde_json::to_string(&details).map_err(|_| Unreadable::TooLarge)?;
        // Two events with the same UID and RECURRENCE-ID (a broken item)
        // still get keys of their own.
        let key = if rows.iter().any(|r| r.key == *key) {
            format!("{key}#{i}")
        } else {
            key.clone()
        };
        rows.push(IndexRow {
            key,
            span_start,
            span_end,
            data,
            details,
        });
    }
    Ok(rows)
}

/// One `VEVENT` read.
struct Event {
    indexed: Indexed,
    details: Details,
    /// The zone of its frame (built once).
    frame_tz: Option<TimeZone>,
}

fn text(c: &Component, name: &str, max: usize) -> String {
    c.first(name)
        .map_or_else(String::new, |p| clean_line(&unescape_text(&p.value), max))
}

/// A time property read into its frame.
pub(crate) fn moment(p: &Property, zones: &Zones<'_>) -> Option<Moment> {
    moment_of(p.value.trim(), p, zones)
}

pub(crate) fn moment_of(value: &str, p: &Property, zones: &Zones<'_>) -> Option<Moment> {
    let plain = |kind, local| Moment {
        kind,
        local,
        zone: None,
        tz: None,
    };
    let date_only = p
        .param("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || value.len() == 8;
    if date_only {
        let day = parse_date(value.get(..8)?)?;
        return Some(plain(Kind::Date, day * DAY));
    }
    let (local, utc) = parse_date_time(value)?;
    if utc {
        return Some(plain(Kind::Utc, local));
    }
    let zone = p.param("TZID").and_then(|t| zones.resolve(t));
    Some(match zone {
        Some((ZoneSpec::Iana(name), _)) if is_utc_name(&name) => plain(Kind::Utc, local),
        Some((z, t)) => Moment {
            kind: Kind::Zoned,
            local,
            zone: Some(z),
            tz: Some(t),
        },
        None => plain(Kind::Floating, local),
    })
}

fn is_utc_name(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "UTC" | "ETC/UTC" | "GMT" | "ETC/GMT" | "ZULU" | "ETC/ZULU" | "UCT" | "ETC/UCT"
    )
}

/// `m` in the frame of an event of `kind` (with `zone`, built as `tz`).
/// A time in the frame's own zone keeps its local time as written (also
/// one that the clocks skip), so it matches the series' start it names.
pub(crate) fn to_frame(
    m: &Moment,
    kind: Kind,
    zone: Option<&ZoneSpec>,
    tz: Option<&TimeZone>,
) -> i64 {
    match kind {
        Kind::Date => m.local.div_euclid(DAY) * DAY,
        Kind::Utc => m.instant_or_local(),
        Kind::Floating => m.local,
        Kind::Zoned if m.kind == Kind::Zoned && m.zone.as_ref() == zone => m.local,
        Kind::Zoned => match (m.kind, tz) {
            (Kind::Utc | Kind::Zoned, Some(tz)) => {
                to_local(m.instant_or_local(), tz).unwrap_or(m.local)
            }
            _ => m.local,
        },
    }
}

/// The values of a list property (`EXDATE:a,b`), each as a moment.
fn moments(p: &Property, zones: &Zones<'_>, out: &mut Vec<Moment>) {
    for value in ical::split_list(&p.value) {
        if out.len() >= MAX_DATES {
            return;
        }
        // A PERIOD (`start/end`): its start.
        let value = value.split('/').next().unwrap_or(value);
        if let Some(m) = moment_of(value, p, zones) {
            out.push(m);
        }
    }
}

fn person(p: &Property) -> StoredPerson {
    let value = p.value.trim();
    let address = value
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("mailto:"))
        .map(|_| &value[7..])
        .map(|a| clean_line(a, 320))
        .filter(|a| usable_address(a) && !a.contains(char::is_whitespace));
    let name = p
        .param("CN")
        .map(|n| clean_line(n, 200))
        .filter(|n| !n.is_empty());
    let status = p.param("PARTSTAT").and_then(|s| {
        Some(match s.to_ascii_uppercase().as_str() {
            "ACCEPTED" => PartStat::Accepted,
            "DECLINED" => PartStat::Declined,
            "TENTATIVE" => PartStat::Tentative,
            "NEEDS-ACTION" => PartStat::NeedsAction,
            "DELEGATED" => PartStat::Delegated,
            _ => return None,
        })
    });
    let role = p.param("ROLE").and_then(|s| {
        Some(match s.to_ascii_uppercase().as_str() {
            "CHAIR" => Role::Chair,
            "REQ-PARTICIPANT" => Role::Required,
            "OPT-PARTICIPANT" => Role::Optional,
            "NON-PARTICIPANT" => Role::NonParticipant,
            _ => return None,
        })
    });
    StoredPerson {
        name,
        address,
        status,
        role,
    }
}

/// Reads one `VEVENT`; `None` without a usable `DTSTART`.
#[allow(clippy::too_many_lines)] // one property after another, kept together
fn read_event(v: &Component, zones: &Zones<'_>) -> Option<Event> {
    let start = moment(v.first("DTSTART")?, zones)?;
    // The length: DTEND, else DURATION, else a day (all-day) or nothing.
    let (mut dur_days, mut dur_secs) = (0i64, 0i64);
    if let Some(end) = v.first("DTEND").and_then(|p| moment(p, zones)) {
        if start.kind == Kind::Date {
            dur_days = (end.local.div_euclid(DAY) - start.local.div_euclid(DAY)).max(1);
        } else {
            let s = match start.kind {
                Kind::Floating => start.local,
                _ => start.instant_or_local(),
            };
            let e = match (start.kind, end.kind) {
                (Kind::Floating, Kind::Floating | Kind::Date) => end.local,
                _ => end.instant_or_local(),
            };
            dur_secs = (e - s).clamp(0, 10_000 * DAY);
        }
    } else if let Some((d, s)) = v.first("DURATION").and_then(|p| parse_duration(&p.value)) {
        if start.kind == Kind::Date {
            dur_days = (d + (s + DAY - 1).div_euclid(DAY)).max(1);
        } else {
            dur_days = d.max(0);
            dur_secs = s.max(0);
        }
    } else if start.kind == Kind::Date {
        dur_days = 1;
    }
    let status = match v
        .first("STATUS")
        .map(|p| p.value.trim().to_ascii_uppercase())
        .as_deref()
    {
        Some("TENTATIVE") => EventStatus::Tentative,
        Some("CANCELLED") => EventStatus::Cancelled,
        _ => EventStatus::Confirmed,
    };
    let free = v
        .first("TRANSP")
        .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("TRANSPARENT"));
    let frame_zone = start.zone.clone();
    let frame_tz = start.tz.clone();
    // The rule: one RRULE only (several are not expanded).
    let mut rules = v.all("RRULE");
    let first_rule = rules.next();
    let several = rules.next().is_some();
    let (rule, rule_parts, rule_unsupported) = match first_rule {
        None => (None, None, false),
        Some(_) if several => (None, None, true),
        Some(p) => {
            let parsed = rrule::parse(&p.value, |u| until(u, &start));
            match parsed {
                ParsedRule::Supported(r, parts) => (Some(r), Some(parts), false),
                ParsedRule::Unsupported => (None, None, true),
            }
        }
    };
    let mut ex = Vec::new();
    for p in v.all("EXDATE") {
        moments(p, zones, &mut ex);
    }
    let mut exdates = Vec::new();
    let mut exdate_days = Vec::new();
    for m in &ex {
        if m.kind == Kind::Date && start.kind != Kind::Date {
            exdate_days.push(m.local.div_euclid(DAY));
        } else {
            exdates.push(to_frame(
                m,
                start.kind,
                frame_zone.as_ref(),
                frame_tz.as_ref(),
            ));
        }
    }
    let (exdates, exdate_days) = (sorted(exdates), sorted(exdate_days));
    let mut rd = Vec::new();
    for p in v.all("RDATE") {
        moments(p, zones, &mut rd);
    }
    let rdates: Vec<i64> = rd
        .iter()
        .map(|m| to_frame(m, start.kind, frame_zone.as_ref(), frame_tz.as_ref()))
        .collect();
    let repeats = rule.is_some() || rule_unsupported || !rdates.is_empty();
    let mut attendees = Vec::new();
    let mut attendees_more = 0u32;
    for p in v.all("ATTENDEE") {
        if attendees.len() < MAX_ATTENDEES {
            attendees.push(person(p));
        } else {
            attendees_more = attendees_more.saturating_add(1);
        }
    }
    let exceptions = u32::try_from(ex.len()).unwrap_or(u32::MAX);
    let organizer_address = v
        .first("ORGANIZER")
        .and_then(|p| person(p).address)
        .map(|a| a.to_lowercase());
    // Everyone's answers: the first people by address, the rest by tag
    // (the account's own answer is found however far down it is).
    let mut answers: Vec<(String, char)> = Vec::new();
    let mut more_answers = String::new();
    let mut answers_cut = false;
    if organizer_address.is_some() {
        for (n, p) in v.all("ATTENDEE").enumerate() {
            let Some(a) = person(p).address.map(|a| a.to_lowercase()) else {
                continue;
            };
            let code = answer_code_of(p);
            if n < MAX_ATTENDEES {
                answers.push((a, code));
            } else if more_answers.len() / 9 < MAX_MORE_ANSWERS {
                more_answers.push_str(&answer_tag(&a));
                more_answers.push(code);
            } else {
                answers_cut = true;
                break;
            }
        }
    }
    let length = dur_days.saturating_mul(DAY).saturating_add(dur_secs);
    let alarms = alarms_of(
        v,
        length,
        (!repeats).then(|| match start.kind {
            Kind::Floating | Kind::Date => start.local,
            _ => start.instant_or_local(),
        }),
    );
    Some(Event {
        indexed: Indexed {
            summary: text(v, "SUMMARY", MAX_SUMMARY_CHARS),
            location: text(v, "LOCATION", MAX_SUMMARY_CHARS),
            status,
            free,
            kind: start.kind,
            start: start.local,
            zone: frame_zone,
            dur_days,
            dur_secs,
            rule: rule.clone(),
            rule_unsupported,
            last: None,
            rdates,
            exdates,
            exdate_days,
            overridden: Vec::new(),
            repeats,
            recurrence_key: None,
            alarms,
            organizer: organizer_address.clone(),
            client_replies: v.first("ORGANIZER").is_some_and(|p| {
                p.param("SCHEDULE-AGENT")
                    .is_some_and(|a| a.trim().eq_ignore_ascii_case("CLIENT"))
            }),
            answers,
            more_answers,
            answers_cut,
        },
        details: Details {
            description: v.first("DESCRIPTION").map_or_else(String::new, |p| {
                clean_multiline(&unescape_text(&p.value), MAX_DESCRIPTION_CHARS)
            }),
            organizer: v.first("ORGANIZER").map(person),
            attendees,
            attendees_more,
            rule,
            rule_parts,
            rule_unsupported,
            exceptions,
            original_start: None,
            original_start_local: None,
        },
        frame_tz,
    })
}

/// `UNTIL` in the frame of `start`, and its parts for showing it.
pub(crate) fn until(value: &str, start: &Moment) -> Option<(i64, RuleParts)> {
    if value.len() == 8 {
        let day = parse_date(value)?;
        let local = if start.kind == Kind::Date {
            day * DAY
        } else {
            day * DAY + DAY - 1
        };
        return Some((
            local,
            RuleParts {
                until_utc: None,
                until_date: Some(day),
            },
        ));
    }
    let (local, utc) = parse_date_time(value)?;
    let m = Moment {
        kind: if utc { Kind::Utc } else { Kind::Floating },
        local,
        zone: None,
        tz: None,
    };
    let frame = match start.kind {
        // An all-day series with a UTC end time: a time on a quarter hour
        // from noon on is the local midnight of the next day east of UTC
        // (Outlook writes the end so), so that day is kept.
        Kind::Date if utc => {
            let secs = local.rem_euclid(DAY);
            let east_midnight = secs % 900 == 0 && secs >= 12 * 3600;
            (local.div_euclid(DAY) + i64::from(east_midnight)) * DAY
        }
        Kind::Date => local.div_euclid(DAY) * DAY,
        Kind::Zoned if utc => to_frame(&m, Kind::Zoned, start.zone.as_ref(), start.tz.as_ref()),
        _ => local,
    };
    Some((
        frame,
        RuleParts {
            until_utc: Some(local),
            until_date: None,
        },
    ))
}

/// Frame local seconds → instant for `ev`, with `viewer` for floating and
/// all-day times.
struct Frame {
    kind: Kind,
    zone: Option<TimeZone>,
    viewer: TimeZone,
}

impl Frame {
    fn new(ev: &Indexed, viewer: &TimeZone) -> Self {
        Self {
            kind: ev.kind,
            zone: ev.zone.as_ref().and_then(ZoneSpec::time_zone),
            viewer: viewer.clone(),
        }
    }

    fn instant(&self, local: i64) -> i64 {
        match self.kind {
            Kind::Utc => local,
            Kind::Zoned => self
                .zone
                .as_ref()
                .and_then(|z| to_instant(local, z))
                .unwrap_or(local),
            Kind::Floating | Kind::Date => to_instant(local, &self.viewer).unwrap_or(local),
        }
    }

    fn local(&self, instant: i64) -> i64 {
        match self.kind {
            Kind::Utc => instant,
            Kind::Zoned => self
                .zone
                .as_ref()
                .and_then(|z| to_local(instant, z))
                .unwrap_or(instant),
            Kind::Floating | Kind::Date => to_local(instant, &self.viewer).unwrap_or(instant),
        }
    }
}

/// The end (frame local seconds plus exact seconds) of an occurrence
/// starting at `local`, as an instant.
fn end_instant(ev: &Indexed, frame: &Frame, local: i64) -> i64 {
    let end_local = local.saturating_add(ev.dur_days.saturating_mul(DAY));
    frame.instant(end_local).saturating_add(ev.dur_secs)
}

/// The span of a row in UTC (widened for floating and all-day times).
fn span(ev: &Indexed) -> (i64, i64) {
    let frame = Frame::new(ev, &TimeZone::UTC);
    let margin = match ev.kind {
        Kind::Floating | Kind::Date => FLOATING_MARGIN,
        _ => 0,
    };
    let first = ev
        .rdates
        .iter()
        .copied()
        .chain(std::iter::once(ev.start))
        .min()
        .unwrap_or(ev.start);
    let mut last = ev
        .rdates
        .iter()
        .copied()
        .max()
        .unwrap_or(ev.start)
        .max(ev.start);
    if let Some(rule) = &ev.rule {
        // The last start: counted when stored ([`settle_rule`]), else the
        // rule's end; a series without either reaches the end of time.
        match (ev.last, rule.until) {
            (Some(end), _) | (None, Some(end)) => last = last.max(end),
            (None, None) => return (frame.instant(first).saturating_sub(margin), i64::MAX),
        }
    }
    let end = end_instant(ev, &frame, last).max(frame.instant(last));
    (
        frame.instant(first).saturating_sub(margin),
        end.saturating_add(margin).saturating_add(1),
    )
}

/// One occurrence of a row in a range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Occ {
    /// The original start in the frame (the key of the occurrence).
    pub key: i64,
    pub start: i64,
    pub end: i64,
    /// All-day: first day and the day after the last.
    pub days: Option<(i64, i64)>,
}

/// The occurrences of `ev` overlapping `[from, to)` (instants), at most
/// `max`; `true` when more were left out. With a budget of its own (one
/// event's details, tests); ranges share one ([`occurrences_within`]).
pub(crate) fn occurrences(
    ev: &Indexed,
    from: i64,
    to: i64,
    viewer: &TimeZone,
    max: usize,
) -> (Vec<Occ>, bool) {
    occurrences_within(ev, from, to, viewer, max, &Budget::new(RANGE_WORK))
}

/// `list` sorted (it is when stored; an older row is sorted here).
fn sorted_list(list: &[i64]) -> Cow<'_, [i64]> {
    if list.windows(2).all(|w| w[0] <= w[1]) {
        Cow::Borrowed(list)
    } else {
        let mut v = list.to_vec();
        v.sort_unstable();
        Cow::Owned(v)
    }
}

/// [`occurrences`], paying for the rule's periods from `budget` (`true`
/// also when the budget cut the expansion).
pub(crate) fn occurrences_within(
    ev: &Indexed,
    from: i64,
    to: i64,
    viewer: &TimeZone,
    max: usize,
    budget: &Budget,
) -> (Vec<Occ>, bool) {
    let frame = Frame::new(ev, viewer);
    let length = ev.dur_days.saturating_mul(DAY).saturating_add(ev.dur_secs);
    // The window of starts, in the frame, with a day either side.
    let window_start = frame.local(from).saturating_sub(length).saturating_sub(DAY);
    let window_end = frame.local(to).saturating_add(DAY);
    let mut starts: Vec<i64> = Vec::new();
    let mut capped = false;
    match &ev.rule {
        Some(rule) => {
            // A series whose last start is known walks as if it ended
            // there, so it jumps to the window instead of counting from
            // its first start.
            let bounded;
            let rule = match ev.last {
                Some(last) => {
                    bounded = Rule {
                        count: None,
                        until: Some(rule.until.map_or(last, |u| u.min(last))),
                        ..rule.clone()
                    };
                    &bounded
                }
                None => rule,
            };
            let mut it =
                Starts::new(rule, ev.start, Some(window_start), budget).with_horizon(window_end);
            for s in it.by_ref() {
                if s >= window_end {
                    break;
                }
                if s >= window_start {
                    if starts.len() >= max.saturating_mul(2) {
                        capped = true;
                        break;
                    }
                    starts.push(s);
                }
            }
            capped |= it.capped;
        }
        None => starts.push(ev.start),
    }
    starts.extend(
        ev.rdates
            .iter()
            .copied()
            .filter(|s| (window_start..window_end).contains(s)),
    );
    starts.sort_unstable();
    starts.dedup();
    let exdates = sorted_list(&ev.exdates);
    let exdate_days = sorted_list(&ev.exdate_days);
    let overridden = sorted_list(&ev.overridden);
    let mut out = Vec::new();
    for s in starts {
        if exdates.binary_search(&s).is_ok()
            || exdate_days.binary_search(&s.div_euclid(DAY)).is_ok()
            || overridden.binary_search(&s).is_ok()
        {
            continue;
        }
        let start = frame.instant(s);
        let end = end_instant(ev, &frame, s).max(start);
        if start >= to || end.max(start + 1) <= from {
            continue;
        }
        if out.len() >= max {
            capped = true;
            break;
        }
        let days = (ev.kind == Kind::Date).then(|| {
            let d = s.div_euclid(DAY);
            (d, d + ev.dur_days.max(1))
        });
        out.push(Occ {
            key: ev.recurrence_key.unwrap_or(s),
            start,
            end,
            days,
        });
    }
    (out, capped)
}

/// `YYYY-MM-DD` of a day number (for the wire).
pub(crate) fn day_text(day: i64) -> String {
    date_text(day)
}

/// The rule summary shown for a stored rule.
pub(crate) fn rule_summary(rule: &Rule, parts: Option<&RuleParts>) -> RuleSummary {
    RuleSummary {
        frequency: match rule.freq {
            rrule::Freq::Daily => Frequency::Daily,
            rrule::Freq::Weekly => Frequency::Weekly,
            rrule::Freq::Monthly => Frequency::Monthly,
            rrule::Freq::Yearly => Frequency::Yearly,
        },
        interval: rule.interval,
        count: rule.count,
        until: parts.and_then(|p| p.until_utc),
        until_date: parts.and_then(|p| p.until_date).map(date_text),
        by_day: rule
            .by_day
            .iter()
            .map(|(n, d)| rrule::by_day_text(*n, *d))
            .collect(),
        by_month_day: rule.by_month_day.clone(),
        by_month: rule.by_month.clone(),
        by_set_pos: rule.by_set_pos.clone(),
    }
}

/// A stored person shown, `you` when the address is `own` (ASCII case
/// folded).
pub(crate) fn person_view(p: &StoredPerson, own: &str) -> Person {
    Person {
        name: p.name.clone(),
        address: p.address.clone(),
        you: p
            .address
            .as_deref()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case(own.trim())),
        status: p.status,
        role: p.role,
    }
}

/// The time zone shown with an event: its IANA zone (never UTC).
pub(crate) fn shown_zone(ev: &Indexed) -> Option<String> {
    match (ev.kind, &ev.zone) {
        (Kind::Zoned, Some(z)) => z.iana().map(str::to_owned),
        _ => None,
    }
}
