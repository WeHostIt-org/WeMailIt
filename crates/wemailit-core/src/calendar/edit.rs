//! Writing events (Calendar round two): the editor's fields, their checks,
//! and the change written line by line into the stored iCalendar text.
//!
//! - **Line by line.** A change is the difference between the fields the
//!   stored event reads as ([`editor`]) and the fields saved. Only the lines
//!   of the edited properties of the one `VEVENT` edited (the series, or one
//!   changed occurrence) are rewritten; every other line (`VTIMEZONE`s,
//!   other events and occurrences, attendees, `X-` properties, unknown
//!   parameters, the order) is copied byte for byte.
//! - **One occurrence** of a series ("This Event Only") is written as a
//!   changed occurrence (`RECURRENCE-ID`): a copy of the series' event
//!   without its rule, at that occurrence's time ([`with_override`]), then
//!   edited like any event. Deleting one occurrence adds an `EXDATE` to the
//!   series in the series' own form (and drops that occurrence's changed
//!   copy, if any).
//! - **All events.** When a series' start moves (day, time or zone), its
//!   `EXDATE`s and its changed occurrences' `RECURRENCE-ID`s move by the
//!   same wall-clock difference in the series' frame, written in the new
//!   form, so changed days stay attached (keeping their own times).
//! - **What the event already has** (which fields are locked, its zone, its
//!   rule) is the stored text's, never the client's word.
//! - **Meetings** (attendees, or an organizer other than the account) and
//!   cancelled events are not changed ([`NotEditable`]).
//! - **New events** are `VCALENDAR` 2.0 with `PRODID`, `UID`, `DTSTAMP`,
//!   `SEQUENCE`; a timed event names its IANA zone (`TZID`) and carries a
//!   `VTIMEZONE` made from the zone database (`UTC` is written with `Z`);
//!   an all-day event has `DATE` values with an exclusive end.
//! - **No line injection.** Text values are escaped; control, direction and
//!   Unicode line-separator characters are refused by [`check`] (and made
//!   spaces if one ever got here); every line written is folded at 75
//!   octets on character boundaries.
//! - **Bounded.** At most [`MAX_EDIT_LINES`] lines are edited; every step is
//!   linear in the item.
//!
//! Nothing here panics on any input: slicing is by checked positions only.

use jiff::tz::TimeZone;

use super::event::{event_key, moment, moment_of, to_frame, Kind, Moment, Zones};
use super::ical::{self, unescape_text, Component, Property};
use super::time::{
    date_text, days_from_civil, days_in_month, parse_date, to_instant, to_local, DAY,
};
use super::tz::ZoneSpec;
use super::{known_zone, MAX_DESCRIPTION_CHARS, MAX_SUMMARY_CHARS};
use crate::contacts::edit::FieldProblem;
use crate::contacts::vcard::{clean_line, clean_multiline};

/// Most lines of an item WeMailIt changes.
pub const MAX_EDIT_LINES: usize = 20_000;
/// The `PRODID` of a new item.
pub const PRODID: &str = "-//WeMailIt//WeMailIt Calendar//EN";
/// Largest repeat interval the editor writes.
pub const MAX_REPEAT_INTERVAL: u32 = 99;
/// Most occurrences a repeat may be limited to.
pub const MAX_REPEAT_COUNT: u32 = 999;
/// Earliest reminder: four weeks before the start (minutes).
pub const MAX_REMINDER_BEFORE: i32 = 28 * 24 * 60;
/// Latest reminder: one day after the start (minutes; all-day "09:00 on the
/// day" is 540 after).
pub const MAX_REMINDER_AFTER: i32 = 24 * 60;
/// Longest event, in days.
pub const MAX_EVENT_DAYS: i64 = 3_660;
/// The first and last years an event may have.
pub const YEARS: (i32, i32) = (1900, 2200);
/// Most octets of a line written (RFC 5545 3.1).
const FOLD_OCTETS: usize = 75;

// ---------------------------------------------------------------------------
// Fields
// ---------------------------------------------------------------------------

/// How often a series repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatFrequency {
    /// Every N days.
    Daily,
    /// Every N weeks.
    Weekly,
    /// Every N months.
    Monthly,
    /// Every N years.
    Yearly,
}

impl RepeatFrequency {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
            Self::Yearly => "yearly",
        }
    }

    /// From the wire name.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "daily" => Self::Daily,
            "weekly" => Self::Weekly,
            "monthly" => Self::Monthly,
            "yearly" => Self::Yearly,
            _ => return None,
        })
    }

    fn rrule(self) -> &'static str {
        match self {
            Self::Daily => "DAILY",
            Self::Weekly => "WEEKLY",
            Self::Monthly => "MONTHLY",
            Self::Yearly => "YEARLY",
        }
    }
}

/// A rule the editor shows and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatRule {
    /// How often.
    pub frequency: RepeatFrequency,
    /// 1 to [`MAX_REPEAT_INTERVAL`].
    pub interval: u32,
    /// `MO` … `SU` (weekly), or one `1WE` … `5WE` (monthly).
    pub by_day: Vec<String>,
    /// One day of the month (monthly), 1 to 31.
    pub by_month_day: Vec<i8>,
    /// The last day (`YYYY-MM-DD`, inclusive).
    pub until: Option<String>,
    /// How many times.
    pub count: Option<u32>,
}

/// The repeat of the editor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Repeat {
    /// Does not repeat.
    #[default]
    None,
    /// The rule as made elsewhere, unchanged ("Repeats (Rule Made
    /// Elsewhere)").
    Kept,
    /// A rule the editor writes.
    Rule(RepeatRule),
}

/// The fields of the event editor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventFields {
    /// The title.
    pub summary: String,
    /// Where.
    pub location: String,
    /// Notes (line breaks as `\n`).
    pub description: String,
    /// An all-day event.
    pub all_day: bool,
    /// `YYYY-MM-DD`.
    pub start_date: String,
    /// `HH:MM` (empty for all-day events).
    pub start_time: String,
    /// `YYYY-MM-DD`; all-day: the last day (inclusive).
    pub end_date: String,
    /// `HH:MM` (empty for all-day events).
    pub end_time: String,
    /// An IANA zone, `UTC`, or `None` (floating, or all-day).
    pub start_zone: Option<String>,
    /// The end's zone (as the start's).
    pub end_zone: Option<String>,
    /// How it repeats.
    pub repeat: Repeat,
    /// Minutes before the start (negative: after); `None`: no reminder.
    pub reminder: Option<i32>,
    /// Show As Free (`TRANSP:TRANSPARENT`).
    pub free: bool,
    /// The invited people's addresses (no `mailto:`), as stored; the
    /// organizer (the account) is never one of them.
    pub attendees: Vec<String>,
}

impl EventFields {
    /// The fields as compared and written: line ends as `\n`, an all-day
    /// event without times or zones, weekday codes in upper case.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.description = self.description.replace("\r\n", "\n").replace('\r', "\n");
        if self.all_day {
            self.start_time.clear();
            self.end_time.clear();
            self.start_zone = None;
            self.end_zone = None;
        }
        if let Repeat::Rule(rule) = &mut self.repeat {
            for d in &mut rule.by_day {
                *d = d.trim().to_ascii_uppercase();
            }
        }
        for a in &mut self.attendees {
            *a = a.trim().to_owned();
        }
        self.attendees.retain(|a| !a.is_empty());
        self
    }
}

/// The fields locked for this event: shown, never changed by WeMailIt.
pub const LOCKABLE: &[&str] = &[
    "summary",
    "location",
    "description",
    "start",
    "end",
    "allDay",
    "repeat",
    "reminder",
    "calendar",
    "attendees",
];

/// Which event the editor changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditScope {
    /// An event that does not repeat.
    Single,
    /// The whole series ("All Events In The Series").
    Series,
    /// One occurrence ("This Event Only").
    Occurrence,
}

impl EditScope {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Series => "series",
            Self::Occurrence => "occurrence",
        }
    }
}

/// An event as the editor opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// The fields as stored.
    pub fields: EventFields,
    /// Fields of [`LOCKABLE`] that cannot be changed here.
    pub locked: Vec<&'static str>,
    /// Which event is changed.
    pub scope: EditScope,
    /// A series: the days changed on their own (`YYYY-MM-DD`, their original
    /// day), at most 20.
    pub changed_days: Vec<String>,
    /// A series: how many days are left out (`EXDATE`).
    pub removed_days: u32,
}

/// Why WeMailIt does not change an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotEditable {
    /// Its calendar is read-only for the account.
    ReadOnlyCalendar,
    /// A meeting organized by someone else: only the organizer changes it.
    Meeting,
    /// Cancelled by its organizer.
    Cancelled,
    /// A series whose rule WeMailIt cannot work out.
    RuleUnsupported,
    /// The item cannot be read safely.
    Unreadable,
    /// No version (`ETag`) is known to change it against.
    NoVersion,
    /// More lines than WeMailIt changes, or too large to save.
    TooLarge,
    /// Saved on the server but not kept here (storage limits).
    NotKept,
    /// The occurrence asked for is not one of the series' (any more).
    NotAnOccurrence,
}

impl NotEditable {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnlyCalendar => "read_only_calendar",
            Self::Meeting => "meeting",
            Self::Cancelled => "cancelled",
            Self::RuleUnsupported => "rule_unsupported",
            Self::Unreadable => "unreadable",
            Self::NoVersion => "no_version",
            Self::TooLarge => "too_large",
            Self::NotKept => "not_kept",
            Self::NotAnOccurrence => "not_an_occurrence",
        }
    }

    /// What to say (engine text).
    pub fn reason(self) -> &'static str {
        match self {
            Self::ReadOnlyCalendar => {
                "This calendar is read-only for this account: changes come from its owner. \
                 Nothing was changed"
            }
            Self::Meeting => {
                "Only the organizer can change this event. You can change your answer. Nothing \
                 was changed"
            }
            Self::Cancelled => "A cancelled event cannot be changed. Nothing was changed",
            Self::RuleUnsupported => {
                "WeMailIt cannot work out how this event repeats, so it does not change it. \
                 Nothing was changed"
            }
            Self::Unreadable => {
                "WeMailIt cannot read this event safely, so it does not change it. Nothing was \
                 changed"
            }
            Self::NoVersion => {
                "The version of this event on the server is not known yet. Sync the calendars \
                 and try again. Nothing was changed"
            }
            Self::TooLarge => {
                "This event is larger than WeMailIt changes safely. Nothing was changed"
            }
            Self::NotKept => {
                "This event shows here after the next sync; change it then. Nothing was changed"
            }
            Self::NotAnOccurrence => {
                "This day is no longer part of the series. Nothing was changed"
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The item text, line by line
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Edit {
    Keep,
    Replace(String),
    Remove,
}

/// Text written next to a line: a new line (folded when written), or bytes
/// copied as they are.
#[derive(Debug, Clone)]
pub(super) enum Written {
    Line(String),
    Raw(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Begin(usize),
    End(usize),
    Prop(usize),
    Outside,
}

#[derive(Debug, Clone)]
pub(super) struct Line {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) prop: Option<Property>,
    pub(super) role: Role,
    pub(super) edit: Edit,
    pub(super) before: Vec<Written>,
    pub(super) after: Vec<Written>,
}

#[derive(Debug, Clone)]
pub(super) struct Comp {
    pub(super) name: String,
    pub(super) begin: usize,
    pub(super) end: usize,
    pub(super) parent: Option<usize>,
}

/// An item's text as lines and components (the first `VCALENDAR` only).
#[derive(Debug, Clone)]
pub(super) struct Doc<'a> {
    pub(super) raw: &'a [u8],
    pub(super) lines: Vec<Line>,
    pub(super) comps: Vec<Comp>,
    pub(super) eol: &'static str,
}

impl<'a> Doc<'a> {
    /// Splits the item into logical lines, joining folded lines, and gives
    /// each line's unfolded text.
    fn physical_lines(raw: &[u8]) -> Result<(Vec<Line>, Vec<String>), NotEditable> {
        let raw_text = std::str::from_utf8(raw).map_err(|_| NotEditable::Unreadable)?;
        let mut lines: Vec<Line> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let mut at = 0usize;
        // Whether the physical line before was empty: the index's reader
        // skips empty lines and joins a folded line to the line before them,
        // which this reader would not; such an item is not changed, so both
        // always read the same properties.
        let mut after_empty = false;
        while at < raw.len() {
            let rest = raw_text.get(at..).ok_or(NotEditable::Unreadable)?;
            let len = rest.find('\n').map_or(rest.len(), |i| i + 1);
            let physical = rest.get(..len).ok_or(NotEditable::Unreadable)?;
            let content = physical.strip_suffix('\n').unwrap_or(physical);
            let content = content.strip_suffix('\r').unwrap_or(content);
            let folded = matches!(content.as_bytes().first(), Some(b' ' | b'\t'));
            if folded && after_empty {
                return Err(NotEditable::Unreadable);
            }
            after_empty = content.is_empty();
            match content.as_bytes().first() {
                Some(b' ' | b'\t') if !lines.is_empty() => {
                    if let (Some(last), Some(text)) = (lines.last_mut(), texts.last_mut()) {
                        last.end = at + len;
                        if text.len() + content.len() > ical::MAX_LINE_BYTES {
                            return Err(NotEditable::TooLarge);
                        }
                        text.push_str(content.get(1..).unwrap_or_default());
                    }
                }
                _ => {
                    if lines.len() >= MAX_EDIT_LINES {
                        return Err(NotEditable::TooLarge);
                    }
                    lines.push(Line {
                        start: at,
                        end: at + len,
                        prop: None,
                        role: Role::Outside,
                        edit: Edit::Keep,
                        before: Vec::new(),
                        after: Vec::new(),
                    });
                    texts.push(content.to_owned());
                }
            }
            at += len;
        }
        Ok((lines, texts))
    }

    pub(super) fn parse(raw: &'a [u8]) -> Result<Self, NotEditable> {
        let (mut lines, texts) = Self::physical_lines(raw)?;
        let mut comps: Vec<Comp> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut done = false;
        for (i, (line, text)) in lines.iter_mut().zip(texts).enumerate() {
            let text = text.trim_start_matches('\u{FEFF}');
            line.prop = ical::content_line(text);
            if done {
                continue;
            }
            let Some(p) = &line.prop else { continue };
            match p.name.as_str() {
                "BEGIN" => {
                    let name = p.value.trim().to_ascii_uppercase();
                    if stack.is_empty() && name != "VCALENDAR" {
                        return Err(NotEditable::Unreadable);
                    }
                    if stack.len() >= ical::MAX_DEPTH || comps.len() >= ical::MAX_COMPONENTS {
                        return Err(NotEditable::TooLarge);
                    }
                    comps.push(Comp {
                        name,
                        begin: i,
                        end: i,
                        parent: stack.last().copied(),
                    });
                    line.role = Role::Begin(comps.len() - 1);
                    stack.push(comps.len() - 1);
                }
                "END" => {
                    let name = p.value.trim().to_ascii_uppercase();
                    let c = stack.pop().ok_or(NotEditable::Unreadable)?;
                    let comp = comps.get_mut(c).ok_or(NotEditable::Unreadable)?;
                    if comp.name != name {
                        return Err(NotEditable::Unreadable);
                    }
                    comp.end = i;
                    line.role = Role::End(c);
                    if stack.is_empty() {
                        done = true;
                    }
                }
                _ => {
                    if let Some(&c) = stack.last() {
                        line.role = Role::Prop(c);
                    }
                }
            }
        }
        if !done || comps.is_empty() {
            return Err(NotEditable::Unreadable);
        }
        let eol = if raw.windows(2).any(|w| w == b"\r\n") || !raw.contains(&b'\n') {
            "\r\n"
        } else {
            "\n"
        };
        Ok(Self {
            raw,
            lines,
            comps,
            eol,
        })
    }

    /// The `VEVENT`s directly in the `VCALENDAR`.
    pub(super) fn events(&self) -> Vec<usize> {
        (0..self.comps.len())
            .filter(|c| {
                self.comps
                    .get(*c)
                    .is_some_and(|x| x.name == "VEVENT" && x.parent == Some(0))
            })
            .collect()
    }

    /// The property lines of component `c` named `name` (not removed).
    pub(super) fn props(&self, c: usize, name: &str) -> Vec<usize> {
        let Some(comp) = self.comps.get(c) else {
            return Vec::new();
        };
        (comp.begin + 1..comp.end)
            .filter(|i| {
                self.lines.get(*i).is_some_and(|l| {
                    l.role == Role::Prop(c)
                        && l.edit != Edit::Remove
                        && l.prop.as_ref().is_some_and(|p| p.name == name)
                })
            })
            .collect()
    }

    pub(super) fn prop(&self, i: usize) -> Option<&Property> {
        self.lines.get(i).and_then(|l| l.prop.as_ref())
    }

    pub(super) fn first(&self, c: usize, name: &str) -> Option<usize> {
        self.props(c, name).first().copied()
    }

    /// The child components of `c` named `name`.
    pub(super) fn children(&self, c: usize, name: &str) -> Vec<usize> {
        (0..self.comps.len())
            .filter(|x| {
                self.comps
                    .get(*x)
                    .is_some_and(|k| k.parent == Some(c) && k.name == name)
            })
            .collect()
    }

    /// Component `c` read as the readers read it (properties and children).
    pub(super) fn component(&self, c: usize) -> Component {
        let mut out = Component {
            name: self.comps.get(c).map_or_default(|x| x.name.clone()),
            ..Component::default()
        };
        let Some(comp) = self.comps.get(c) else {
            return out;
        };
        for i in comp.begin + 1..comp.end {
            match self.lines.get(i).map(|l| l.role) {
                Some(Role::Prop(x)) if x == c => {
                    if let Some(p) = self.prop(i) {
                        out.properties.push(p.clone());
                    }
                }
                Some(Role::Begin(child))
                    if self.comps.get(child).is_some_and(|k| k.parent == Some(c)) =>
                {
                    out.children.push(self.component(child));
                }
                _ => {}
            }
        }
        out
    }

    pub(super) fn line_bytes(&self, i: usize) -> Vec<u8> {
        let Some(l) = self.lines.get(i) else {
            return Vec::new();
        };
        let mut out = self.raw.get(l.start..l.end).unwrap_or_default().to_vec();
        if !out.ends_with(b"\n") {
            out.extend_from_slice(self.eol.as_bytes());
        }
        out
    }

    pub(super) fn set(&mut self, i: usize, edit: Edit) {
        if let Some(l) = self.lines.get_mut(i) {
            l.edit = edit;
        }
    }

    pub(super) fn insert_before(&mut self, i: usize, w: Written) {
        if let Some(l) = self.lines.get_mut(i) {
            l.before.push(w);
        }
    }

    pub(super) fn insert_after(&mut self, i: usize, w: Written) {
        if let Some(l) = self.lines.get_mut(i) {
            l.after.push(w);
        }
    }

    pub(super) fn remove_comp(&mut self, c: usize) {
        if let Some(comp) = self.comps.get(c).cloned() {
            for i in comp.begin..=comp.end {
                self.set(i, Edit::Remove);
            }
        }
    }

    /// Line `i` with its value replaced by `value` (already escaped), its
    /// name and parameters kept as written.
    pub(super) fn with_value(&self, i: usize, value: &str) -> Option<String> {
        let unfolded = self.unfolded(i)?;
        let colon = head_end(&unfolded)?;
        Some(format!("{}:{value}", unfolded.get(..colon)?))
    }

    /// Line `i` with the parameter `param` (`NAME=value`, already safe)
    /// added after its others, its value kept as written.
    pub(super) fn with_param(&self, i: usize, param: &str) -> Option<String> {
        let unfolded = self.unfolded(i)?;
        let colon = head_end(&unfolded)?;
        Some(format!(
            "{};{param}{}",
            unfolded.get(..colon)?,
            unfolded.get(colon..)?
        ))
    }

    /// The text of line `i` without its folds.
    fn unfolded(&self, i: usize) -> Option<String> {
        let l = self.lines.get(i)?;
        let text = std::str::from_utf8(self.raw.get(l.start..l.end)?).ok()?;
        let unfolded: String = text
            .split('\n')
            .map(|p| p.strip_suffix('\r').unwrap_or(p))
            .enumerate()
            .map(|(n, p)| {
                if n == 0 {
                    p
                } else {
                    p.get(1..).unwrap_or_default()
                }
            })
            .collect();
        Some(unfolded.trim_start_matches('\u{FEFF}').to_owned())
    }

    /// Where a new property of component `c` goes: before its first child
    /// component (RFC 5545 puts a component's properties before its
    /// `VALARM`s), else before its end.
    pub(super) fn property_slot(&self, c: usize) -> Option<usize> {
        let comp = self.comps.get(c)?;
        let child = (comp.begin + 1..comp.end).find(|i| {
            self.lines.get(*i).is_some_and(|l| match l.role {
                Role::Begin(k) => self.comps.get(k).is_some_and(|x| x.parent == Some(c)),
                _ => false,
            })
        });
        Some(child.unwrap_or(comp.end))
    }

    /// Sets the value of the first `name` of `c`, or adds the line `name:value`
    /// with its properties (before any child component).
    pub(super) fn set_or_add(&mut self, c: usize, name: &str, value: &str) {
        if let Some(i) = self.first(c, name) {
            if let Some(text) = self.with_value(i, value) {
                self.set(i, Edit::Replace(text));
            }
        } else if let Some(at) = self.property_slot(c) {
            self.insert_before(at, Written::Line(format!("{name}:{value}")));
        }
    }

    pub(super) fn render(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(self.raw.len() + 512);
        let eol = self.eol;
        let push = |out: &mut Vec<u8>, w: &Written| {
            if out.last().is_some_and(|b| *b != b'\n') {
                out.extend_from_slice(eol.as_bytes());
            }
            match w {
                Written::Line(text) => out.extend_from_slice(fold(text, eol).as_bytes()),
                Written::Raw(bytes) => out.extend_from_slice(bytes),
            }
        };
        for line in &self.lines {
            for w in &line.before {
                push(&mut out, w);
            }
            match &line.edit {
                Edit::Keep => {
                    if out.last().is_some_and(|b| *b != b'\n') {
                        out.extend_from_slice(eol.as_bytes());
                    }
                    out.extend_from_slice(self.raw.get(line.start..line.end).unwrap_or_default());
                }
                Edit::Replace(text) => push(&mut out, &Written::Line(text.clone())),
                Edit::Remove => {}
            }
            for w in &line.after {
                push(&mut out, w);
            }
        }
        out
    }
}

/// Where the name and parameters of a line end (its first colon outside
/// double quotes).
pub(super) fn head_end(text: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ':' && !quoted {
            return Some(i);
        }
    }
    None
}

/// Whether `c` must never stand in a written line.
fn breaks_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// `line` folded at [`FOLD_OCTETS`] octets on character boundaries, each
/// part ended with `eol`; any control or line-separator character left is
/// made a space, so a value can never start a line of its own.
pub(super) fn fold(line: &str, eol: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3 + 2);
    let mut used = 0usize;
    for c in line.chars() {
        let c = if breaks_line(c) { ' ' } else { c };
        let n = c.len_utf8();
        if used + n > FOLD_OCTETS {
            out.push_str(eol);
            out.push(' ');
            used = 1;
        }
        out.push(c);
        used += n;
    }
    out.push_str(eol);
    out
}

/// A `TEXT` value escaped (RFC 5545 3.3.11).
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' | '\u{2028}' | '\u{2029}' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Whether `c` is refused in a value (`lines`: line breaks allowed).
fn refused_char(c: char, lines: bool) -> bool {
    if c == '\n' {
        return !lines;
    }
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

// ---------------------------------------------------------------------------
// Times
// ---------------------------------------------------------------------------

/// `YYYY-MM-DD` as a day number, within [`YEARS`].
fn day_of(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 10 || b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    // Digits only: `parse` would take a sign (`+1`).
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    let y: i32 = text.get(0..4)?.parse().ok()?;
    let m: u32 = text.get(5..7)?.parse().ok()?;
    let d: u32 = text.get(8..10)?.parse().ok()?;
    if !(YEARS.0..=YEARS.1).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    if d > days_in_month(y, m) {
        return None;
    }
    days_from_civil(y, m, d)
}

/// `HH:MM` as seconds of the day.
fn time_of(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 5 || b.get(2) != Some(&b':') {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 2 || c.is_ascii_digit())
    {
        return None;
    }
    let h: i64 = text.get(0..2)?.parse().ok()?;
    let m: i64 = text.get(3..5)?.parse().ok()?;
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 3600 + m * 60)
}

/// `HH:MM` of local seconds.
fn hm_text(local: i64) -> String {
    let s = local.rem_euclid(DAY);
    format!("{:02}:{:02}", s / 3600, (s / 60) % 60)
}

/// `YYYYMMDD` of day `day`.
fn ical_date(day: i64) -> String {
    date_text(day).replace('-', "")
}

/// `YYYYMMDDTHHMMSS` of local seconds.
fn ical_local(local: i64) -> String {
    let s = local.rem_euclid(DAY);
    format!(
        "{}T{:02}{:02}{:02}",
        ical_date(local.div_euclid(DAY)),
        s / 3600,
        (s / 60) % 60,
        s % 60
    )
}

/// How a time is written: its frame and, for a zone, the `TZID` text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Form {
    Date,
    Floating,
    Utc,
    Zoned(String),
}

impl Form {
    fn kind(&self) -> Kind {
        match self {
            Form::Date => Kind::Date,
            Form::Floating => Kind::Floating,
            Form::Utc => Kind::Utc,
            Form::Zoned(_) => Kind::Zoned,
        }
    }

    /// The parameters and value of a time in this form (`;TZID=…:value`).
    fn write(&self, name: &str, local: i64) -> String {
        match self {
            Form::Date => format!("{name};VALUE=DATE:{}", ical_date(local.div_euclid(DAY))),
            Form::Floating => format!("{name}:{}", ical_local(local)),
            Form::Utc => format!("{name}:{}Z", ical_local(local)),
            Form::Zoned(tzid) => format!("{name};TZID={}:{}", tzid_param(tzid), ical_local(local)),
        }
    }

    /// A list of values in this form (`EXDATE`).
    fn write_list(&self, name: &str, locals: &[i64]) -> String {
        let values: Vec<String> = locals
            .iter()
            .map(|l| match self {
                Form::Date => ical_date(l.div_euclid(DAY)),
                Form::Utc => format!("{}Z", ical_local(*l)),
                Form::Floating | Form::Zoned(_) => ical_local(*l),
            })
            .collect();
        let head = match self {
            Form::Date => format!("{name};VALUE=DATE"),
            Form::Zoned(tzid) => format!("{name};TZID={}", tzid_param(tzid)),
            Form::Floating | Form::Utc => name.to_owned(),
        };
        format!("{head}:{}", values.join(","))
    }
}

/// Whether a stored `TZID` text can be written back as a parameter: no
/// double quote and no control character (those cannot be quoted).
fn tzid_writable(tzid: &str) -> bool {
    !tzid.is_empty() && !tzid.chars().any(|c| c == '"' || breaks_line(c))
}

/// A `TZID` text as a parameter value: quoted when it holds a character
/// that would end the parameter or the name (`:`, `;`, `,`), so a stored
/// zone's text never becomes another parameter or the value.
fn tzid_param(tzid: &str) -> String {
    if tzid.contains([':', ';', ',']) {
        format!("\"{tzid}\"")
    } else {
        tzid.to_owned()
    }
}

/// The zone of a field (`None` floating), built.
fn zone_of(name: Option<&str>) -> Option<TimeZone> {
    match name {
        Some("UTC") => Some(TimeZone::UTC),
        Some(n) => TimeZone::get(n).ok(),
        None => None,
    }
}

/// Local seconds in a zone → the instant (floating: as UTC).
fn instant(local: i64, zone: Option<&TimeZone>) -> Option<i64> {
    match zone {
        Some(z) => to_instant(local, z),
        None => Some(local),
    }
}

/// Whether `local` does not exist in `zone` (skipped when the clocks go
/// forward).
fn skipped(local: i64, zone: Option<&TimeZone>) -> bool {
    match zone {
        Some(z) => to_instant(local, z).and_then(|i| to_local(i, z)) != Some(local),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Reading an event into the editor's fields
// ---------------------------------------------------------------------------

/// A `VEVENT` of an item, found.
struct Target {
    comp: usize,
    uid: Option<String>,
    /// Its `RECURRENCE-ID`, when it is a changed occurrence.
    rid: Option<usize>,
    /// The series' `VEVENT` of the same `UID` (a changed occurrence's).
    master: Option<usize>,
}

fn find_target(doc: &Doc<'_>, key: &str) -> Result<Target, NotEditable> {
    let mut found: Vec<usize> = Vec::new();
    for c in doc.events() {
        let uid = doc
            .first(c, "UID")
            .and_then(|i| doc.prop(i))
            .map(|p| p.value.trim().to_owned());
        let rid = doc.first(c, "RECURRENCE-ID").and_then(|i| doc.prop(i));
        if event_key(uid.as_deref(), rid) == key {
            found.push(c);
        }
    }
    // A broken item with two events of one key is not changed.
    let [comp] = found.as_slice() else {
        return Err(NotEditable::Unreadable);
    };
    let comp = *comp;
    let uid = doc
        .first(comp, "UID")
        .and_then(|i| doc.prop(i))
        .map(|p| p.value.trim().to_owned());
    let rid = doc.first(comp, "RECURRENCE-ID");
    let master = if rid.is_some() {
        doc.events().into_iter().find(|c| {
            doc.first(*c, "RECURRENCE-ID").is_none()
                && doc
                    .first(*c, "UID")
                    .and_then(|i| doc.prop(i))
                    .map(|p| p.value.trim().to_owned())
                    == uid
        })
    } else {
        None
    };
    Ok(Target {
        comp,
        uid,
        rid,
        master,
    })
}

/// The overrides (changed occurrences) of the series `master`.
pub(super) fn overrides_of(doc: &Doc<'_>, master: usize) -> Vec<usize> {
    let uid = doc
        .first(master, "UID")
        .and_then(|i| doc.prop(i))
        .map(|p| p.value.trim().to_owned());
    doc.events()
        .into_iter()
        .filter(|c| {
            *c != master
                && doc.first(*c, "RECURRENCE-ID").is_some()
                && doc
                    .first(*c, "UID")
                    .and_then(|i| doc.prop(i))
                    .map(|p| p.value.trim().to_owned())
                    == uid
        })
        .collect()
}

pub(super) fn vtimezones(doc: &Doc<'_>) -> Vec<Component> {
    doc.children(0, "VTIMEZONE")
        .into_iter()
        .take(50)
        .map(|c| doc.component(c))
        .collect()
}

/// The form of a time property as read (`zones` resolves `TZID`s);
/// `None` when it names a zone WeMailIt cannot name.
fn form_of(p: &Property, m: &Moment) -> Option<Form> {
    Some(match m.kind {
        Kind::Date => Form::Date,
        Kind::Floating => {
            if p.param("TZID").is_some() {
                // A zone WeMailIt does not know: never rewritten.
                return None;
            }
            Form::Floating
        }
        Kind::Utc => Form::Utc,
        Kind::Zoned => match &m.zone {
            Some(ZoneSpec::Iana(_)) => {
                let tzid = p.param("TZID")?.trim();
                // Text that cannot be written back safely: times locked.
                if !tzid_writable(tzid) {
                    return None;
                }
                Form::Zoned(tzid.to_owned())
            }
            _ => return None,
        },
    })
}

/// The editor's zone name of a moment.
fn zone_name(m: &Moment) -> Option<String> {
    match (m.kind, &m.zone) {
        (Kind::Utc, _) => Some("UTC".to_owned()),
        (Kind::Zoned, Some(ZoneSpec::Iana(n))) => Some(n.clone()),
        _ => None,
    }
}

fn lock(locked: &mut Vec<&'static str>, field: &'static str) {
    if !locked.contains(&field) {
        locked.push(field);
    }
}

/// A text property read for the editor: its text, and whether it must be
/// locked (several lines, too long, characters the editor does not write,
/// or an alternative representation that would go stale).
fn text_field(c: &Component, name: &str, max: usize, lines: bool) -> (String, bool) {
    let mut all = c.all(name);
    let Some(p) = all.next() else {
        return (String::new(), false);
    };
    let several = all.next().is_some();
    let text = unescape_text(&p.value);
    let text = if lines {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    let bad = several
        || p.param("ALTREP").is_some()
        || text.chars().count() > max
        || text.chars().any(|ch| refused_char(ch, lines));
    if bad {
        let shown = if lines {
            clean_multiline(&text, max)
        } else {
            clean_line(&text, max)
        };
        (shown, true)
    } else {
        (text, false)
    }
}

/// The address of an `ORGANIZER` or `ATTENDEE` (`mailto:` removed).
pub(super) fn address(p: &Property) -> String {
    let v = p.value.trim();
    v.get(..7)
        .filter(|s| s.eq_ignore_ascii_case("mailto:"))
        .and_then(|_| v.get(7..))
        .unwrap_or(v)
        .trim()
        .to_owned()
}

/// Whether `p` (an `ORGANIZER` or `ATTENDEE`) is the address `own`.
pub(super) fn is_own(p: &Property, own: &str) -> bool {
    let own = own.trim();
    !own.is_empty() && address(p).eq_ignore_ascii_case(own)
}

/// Whether `p`'s value is a `mailto:` address.
fn is_mailto(p: &Property) -> bool {
    p.value
        .trim()
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
}

/// Why the event `c` is not changed by WeMailIt: a meeting organized by
/// someone else (an organizer other than `own`, or attendees without an
/// organizer), or cancelled. Meetings `own` organizes are changed here (the
/// calendar server sends the invitations and updates, RFC 6638).
fn refused(c: &Component, own: &str) -> Option<NotEditable> {
    let organizers: Vec<&Property> = c.all("ORGANIZER").collect();
    let foreign = organizers.iter().any(|p| !is_own(p, own));
    if foreign || (organizers.is_empty() && c.first("ATTENDEE").is_some()) {
        return Some(NotEditable::Meeting);
    }
    if c.first("STATUS")
        .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED"))
    {
        return Some(NotEditable::Cancelled);
    }
    None
}

/// The parts of an `RRULE` value (`KEY=VALUE;…`), upper-cased keys.
fn rule_parts(value: &str) -> Vec<(String, String)> {
    value
        .split(';')
        .filter(|p| !p.trim().is_empty())
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((k.trim().to_ascii_uppercase(), v.trim().to_owned()))
        })
        .collect()
}

/// The repeat the editor shows for `rule` of an event starting at `start`:
/// a rule it writes, or [`Repeat::Kept`].
#[allow(clippy::too_many_lines)] // one rule part after another
fn read_rule(value: &str, start: &Moment) -> Repeat {
    let parts = rule_parts(value);
    let get = |k: &str| parts.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let mut seen: Vec<&str> = Vec::new();
    for (k, _) in &parts {
        if seen.contains(&k.as_str()) {
            return Repeat::Kept;
        }
        seen.push(k);
    }
    let Some(freq) = get("FREQ").and_then(|f| match f.to_ascii_uppercase().as_str() {
        "DAILY" => Some(RepeatFrequency::Daily),
        "WEEKLY" => Some(RepeatFrequency::Weekly),
        "MONTHLY" => Some(RepeatFrequency::Monthly),
        "YEARLY" => Some(RepeatFrequency::Yearly),
        _ => None,
    }) else {
        return Repeat::Kept;
    };
    let allowed = [
        "FREQ",
        "INTERVAL",
        "COUNT",
        "UNTIL",
        "BYDAY",
        "BYMONTHDAY",
        "BYMONTH",
        "WKST",
    ];
    if parts.iter().any(|(k, _)| !allowed.contains(&k.as_str())) {
        return Repeat::Kept;
    }
    if get("WKST").is_some_and(|w| !w.eq_ignore_ascii_case("MO")) {
        return Repeat::Kept;
    }
    let interval = match get("INTERVAL") {
        None => 1,
        Some(i) => match i.parse::<u32>() {
            Ok(n) if (1..=MAX_REPEAT_INTERVAL).contains(&n) => n,
            _ => return Repeat::Kept,
        },
    };
    let count = match get("COUNT") {
        None => None,
        Some(c) => match c.parse::<u32>() {
            Ok(n) if (1..=MAX_REPEAT_COUNT).contains(&n) => Some(n),
            _ => return Repeat::Kept,
        },
    };
    let until = match get("UNTIL") {
        None => None,
        Some(u) => match until_day(u, start) {
            Some(d) => Some(date_text(d)),
            None => return Repeat::Kept,
        },
    };
    if count.is_some() && until.is_some() {
        return Repeat::Kept;
    }
    let by_day: Vec<String> = get("BYDAY").map_or_default(|d| {
        d.split(',')
            .map(|x| x.trim().to_ascii_uppercase())
            .collect()
    });
    let by_month_day: Vec<i8> = match get("BYMONTHDAY") {
        None => Vec::new(),
        Some(d) => match d.parse::<i8>() {
            Ok(n) if (1..=31).contains(&n) => vec![n],
            _ => return Repeat::Kept,
        },
    };
    let start_day = start.local.div_euclid(DAY);
    let (_, start_month, start_dom) = super::time::civil_from_days(start_day);
    let ok = match freq {
        RepeatFrequency::Daily => {
            by_day.is_empty() && by_month_day.is_empty() && get("BYMONTH").is_none()
        }
        RepeatFrequency::Weekly => {
            get("BYMONTH").is_none()
                && by_month_day.is_empty()
                && by_day.iter().all(|d| plain_day(d))
                && by_day.len() <= 7
        }
        RepeatFrequency::Monthly => {
            get("BYMONTH").is_none()
                && match (by_day.as_slice(), by_month_day.as_slice()) {
                    ([], [] | [_]) => true,
                    ([d], []) => ordinal_day(d).is_some(),
                    _ => false,
                }
        }
        RepeatFrequency::Yearly => {
            by_day.is_empty()
                && get("BYMONTH").is_none_or(|m| m.parse::<u32>().ok() == Some(start_month))
                && by_month_day
                    .first()
                    .is_none_or(|d| u32::try_from(*d).ok() == Some(start_dom))
        }
    };
    if !ok {
        return Repeat::Kept;
    }
    let mut by_day = by_day;
    let mut by_month_day = by_month_day;
    if freq == RepeatFrequency::Yearly {
        by_month_day.clear();
    }
    if freq == RepeatFrequency::Weekly {
        // In the week's order, each once.
        let order = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
        by_day = order
            .iter()
            .filter(|o| by_day.iter().any(|d| d == *o))
            .map(|o| (*o).to_owned())
            .collect();
    }
    Repeat::Rule(RepeatRule {
        frequency: freq,
        interval,
        by_day,
        by_month_day,
        until,
        count,
    })
}

fn plain_day(d: &str) -> bool {
    super::rrule::weekday_code(d).is_some()
}

/// `1WE` … `5WE`: the ordinal and weekday.
fn ordinal_day(d: &str) -> Option<(u8, u8)> {
    let (n, code) = d.split_at_checked(1)?;
    let n: u8 = n.parse().ok()?;
    ((1..=5).contains(&n)).then_some(())?;
    Some((n, super::rrule::weekday_code(code)?))
}

/// The last day (day number, in the series' frame) an occurrence of a
/// series starting at `start` can have under `UNTIL` value `u`: the day of
/// `UNTIL`, or the day before when `UNTIL` is earlier in its day than the
/// series' time of day (`UNTIL=…T000000Z` of a 09:00 series ends the day
/// before). For rules whose occurrences keep the start's time of day.
fn until_day(u: &str, start: &Moment) -> Option<i64> {
    if u.len() == 8 {
        return parse_date(u);
    }
    let (local, utc) = super::time::parse_date_time(u)?;
    let frame_local = match (utc, start.kind, &start.tz) {
        (true, Kind::Zoned, Some(tz)) => to_local(local, tz)?,
        _ => local,
    };
    let day = frame_local.div_euclid(DAY);
    if start.kind != Kind::Date && frame_local.rem_euclid(DAY) < start.local.rem_euclid(DAY) {
        Some(day - 1)
    } else {
        Some(day)
    }
}

/// The `VALARM`s of `c` as the editor's one reminder, or `Err(())` when
/// they are not one it shows (several, a time, from the end, repeated, mail).
#[allow(clippy::many_single_char_names)] // one short name per part of a TRIGGER
fn read_reminder(c: &Component) -> Result<Option<i32>, ()> {
    let alarms: Vec<&Component> = c.children.iter().filter(|k| k.name == "VALARM").collect();
    match alarms.as_slice() {
        [] => Ok(None),
        [a] => {
            let shows = a.first("ACTION").is_none_or(|x| {
                matches!(
                    x.value.trim().to_ascii_uppercase().as_str(),
                    "DISPLAY" | "AUDIO"
                )
            });
            let t = a.first("TRIGGER").ok_or(())?;
            if !shows
                || a.first("REPEAT").is_some()
                || t.param("VALUE")
                    .is_some_and(|v| v.eq_ignore_ascii_case("DATE-TIME"))
                || t.param("RELATED")
                    .is_some_and(|r| r.eq_ignore_ascii_case("END"))
            {
                return Err(());
            }
            let (d, s) = super::time::parse_duration(&t.value).ok_or(())?;
            let secs = d * DAY + s;
            if secs % 60 != 0 {
                return Err(());
            }
            let before = i32::try_from(-secs / 60).map_err(|_| ())?;
            if !(-MAX_REMINDER_AFTER..=MAX_REMINDER_BEFORE).contains(&before) {
                return Err(());
            }
            Ok(Some(before))
        }
        _ => Err(()),
    }
}

/// What the editor needs of one `VEVENT`, with what changing it needs.
struct Read {
    editor: Editor,
    start: Moment,
    start_form: Option<Form>,
    end_form: Option<Form>,
}

/// Reads `VEVENT` `c` of `doc` for the editor (`scope` decided by the
/// caller).
#[allow(clippy::too_many_lines)] // one field after another, kept together
fn read_event(
    doc: &Doc<'_>,
    zones: &Zones<'_>,
    c: usize,
    scope: EditScope,
    own: &str,
) -> Result<Read, NotEditable> {
    let comp = doc.component(c);
    if let Some(why) = refused(&comp, own) {
        return Err(why);
    }
    let mut locked: Vec<&'static str> = vec!["calendar"];
    let (summary, lock_summary) = text_field(&comp, "SUMMARY", MAX_SUMMARY_CHARS, false);
    let (location, lock_location) = text_field(&comp, "LOCATION", MAX_SUMMARY_CHARS, false);
    let (description, mut lock_description) =
        text_field(&comp, "DESCRIPTION", MAX_DESCRIPTION_CHARS, true);
    lock_description |= comp
        .properties
        .iter()
        .any(|p| p.name == "X-ALT-DESC" || p.name == "STYLED-DESCRIPTION");
    if lock_summary {
        lock(&mut locked, "summary");
    }
    if lock_location {
        lock(&mut locked, "location");
    }
    if lock_description {
        lock(&mut locked, "description");
    }
    let start_prop = comp.first("DTSTART").ok_or(NotEditable::Unreadable)?;
    let start = moment(start_prop, zones).ok_or(NotEditable::Unreadable)?;
    let start_form = form_of(start_prop, &start);
    let all_day = start.kind == Kind::Date;
    // The end: DTEND, else DTSTART + DURATION, else the start (a day).
    let end_prop = comp.first("DTEND");
    let (end_local, end_name, end_form) = if let Some(p) = end_prop {
        let m = moment(p, zones).ok_or(NotEditable::Unreadable)?;
        if (m.kind == Kind::Date) == all_day {
            (m.local, zone_name(&m), form_of(p, &m))
        } else {
            (start.local, zone_name(&start), None)
        }
    } else if let Some((d, s)) = comp
        .first("DURATION")
        .and_then(|p| super::time::parse_duration(&p.value))
    {
        if all_day {
            let days = (d + (s + DAY - 1).div_euclid(DAY)).max(1);
            (start.local + days * DAY, None, start_form.clone())
        } else {
            let end_instant = instant(start.local + d * DAY, start.tz.as_ref())
                .map(|i| i + s)
                .ok_or(NotEditable::Unreadable)?;
            let local = match &start.tz {
                Some(tz) => to_local(end_instant, tz).ok_or(NotEditable::Unreadable)?,
                None => end_instant,
            };
            (local, zone_name(&start), start_form.clone())
        }
    } else if all_day {
        (start.local + DAY, None, start_form.clone())
    } else {
        (start.local, zone_name(&start), start_form.clone())
    };
    if start_form.is_none() || end_form.is_none() {
        lock(&mut locked, "start");
        lock(&mut locked, "end");
        lock(&mut locked, "allDay");
    }
    let (start_date, start_time, end_date, end_time) = if all_day {
        let last = (end_local.div_euclid(DAY) - 1).max(start.local.div_euclid(DAY));
        (
            date_text(start.local.div_euclid(DAY)),
            String::new(),
            date_text(last),
            String::new(),
        )
    } else {
        (
            date_text(start.local.div_euclid(DAY)),
            hm_text(start.local),
            date_text(end_local.div_euclid(DAY)),
            hm_text(end_local),
        )
    };
    // Seconds the editor does not show: never rounded away.
    if !all_day && (start.local % 60 != 0 || end_local % 60 != 0) {
        lock(&mut locked, "start");
        lock(&mut locked, "end");
        lock(&mut locked, "allDay");
    }
    let mut changed_days = Vec::new();
    let mut removed_days = 0u32;
    // A changed day (`RECURRENCE-ID`), also one stored without its series,
    // never gets a rule of its own: an override cannot repeat (RFC 5545).
    let repeat = if scope == EditScope::Occurrence || comp.first("RECURRENCE-ID").is_some() {
        lock(&mut locked, "repeat");
        Repeat::None
    } else {
        let rules: Vec<&Property> = comp.all("RRULE").collect();
        let has_rdate = comp.first("RDATE").is_some() || comp.first("EXRULE").is_some();
        for p in comp.all("EXDATE") {
            removed_days = removed_days
                .saturating_add(u32::try_from(ical::split_list(&p.value).count()).unwrap_or(0));
        }
        if scope == EditScope::Series {
            for o in overrides_of(doc, c).into_iter().take(20) {
                if let Some(m) = doc
                    .first(o, "RECURRENCE-ID")
                    .and_then(|i| doc.prop(i))
                    .and_then(|p| moment(p, zones))
                {
                    let local = to_frame(&m, start.kind, start.zone.as_ref(), start.tz.as_ref());
                    changed_days.push(date_text(local.div_euclid(DAY)));
                }
            }
            changed_days.sort();
        }
        if has_rdate {
            // Extra days: the start and the rule are not moved here.
            lock(&mut locked, "start");
            lock(&mut locked, "end");
            lock(&mut locked, "allDay");
            lock(&mut locked, "repeat");
            Repeat::Kept
        } else {
            match rules.as_slice() {
                [] => Repeat::None,
                [p] => {
                    let repeat = read_rule(&p.value, &start);
                    // A rule made elsewhere is kept as written; when the start
                    // moves only its UNTIL is rewritten ([`moved_until`]). A
                    // rule with times of its own, or an UNTIL that cannot be
                    // read, cannot follow the start: the times are locked.
                    if repeat == Repeat::Kept
                        && (rule_sets_times(&p.value) || until_unreadable(&p.value, &start))
                    {
                        lock(&mut locked, "start");
                        lock(&mut locked, "end");
                        lock(&mut locked, "allDay");
                    }
                    repeat
                }
                _ => return Err(NotEditable::RuleUnsupported),
            }
        }
    };
    let reminder = if let Ok(r) = read_reminder(&comp) {
        r
    } else {
        lock(&mut locked, "reminder");
        None
    };
    let free = comp
        .first("TRANSP")
        .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("TRANSPARENT"));
    // The invited people (the organizer, if listed as one, left out). Ones
    // WeMailIt cannot write back (not an address, too many) lock the field,
    // and so does one day of a series (its people are the series').
    let people: Vec<&Property> = comp.all("ATTENDEE").filter(|p| !is_own(p, own)).collect();
    if people.len() > super::MAX_ATTENDEES
        || people.iter().any(|p| {
            let a = address(p);
            !is_mailto(p) || a.is_empty() || clean_line(&a, 254) != a
        })
        || scope == EditScope::Occurrence
        || comp.first("RECURRENCE-ID").is_some()
    {
        lock(&mut locked, "attendees");
    }
    let attendees: Vec<String> = people
        .iter()
        .take(super::MAX_ATTENDEES)
        .map(|p| clean_line(&address(p), 254))
        .collect();
    let fields = EventFields {
        summary,
        location,
        description,
        all_day,
        start_date,
        start_time,
        end_date,
        end_time,
        start_zone: if all_day { None } else { zone_name(&start) },
        end_zone: if all_day { None } else { end_name },
        repeat,
        reminder,
        free,
        attendees,
    }
    .normalized();
    Ok(Read {
        editor: Editor {
            fields,
            locked,
            scope,
            changed_days,
            removed_days,
        },
        start,
        start_form,
        end_form,
    })
}

/// The scope of a target `VEVENT`.
fn scope_of(doc: &Doc<'_>, t: &Target) -> EditScope {
    if t.rid.is_some() && t.master.is_some() {
        EditScope::Occurrence
    } else if t.rid.is_none() && doc.first(t.comp, "RRULE").is_some()
        || doc.first(t.comp, "RDATE").is_some()
    {
        EditScope::Series
    } else {
        EditScope::Single
    }
}

/// The editor's view of the event with key `key` (the index row's: its
/// `UID` and `RECURRENCE-ID`) in item `raw`; `own` is the account's address.
///
/// # Errors
///
/// Why it cannot be changed.
pub fn editor(raw: &[u8], key: &str, own: &str) -> Result<Editor, NotEditable> {
    let doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    if let Some(m) = t.master {
        // A changed occurrence of a meeting series is a meeting too.
        if let Some(why) = refused(&doc.component(m), own) {
            return Err(why);
        }
    }
    let scope = scope_of(&doc, &t);
    read_event(&doc, &zones, t.comp, scope, own).map(|r| r.editor)
}

/// The key of the series of the changed occurrence with key `key` (`None`
/// when it is not one, or the item cannot be read).
pub fn series_key(raw: &[u8], key: &str) -> Option<String> {
    let doc = Doc::parse(raw).ok()?;
    let t = find_target(&doc, key).ok()?;
    t.master?;
    t.rid?;
    Some(event_key(t.uid.as_deref(), None))
}

/// Whether item `raw` holds the event with key `key` (a changed day still
/// in its series); `None` when the item cannot be read.
pub fn holds_event(raw: &[u8], key: &str) -> Option<bool> {
    let doc = Doc::parse(raw).ok()?;
    let found = doc.events().into_iter().any(|c| {
        let uid = doc
            .first(c, "UID")
            .and_then(|i| doc.prop(i))
            .map(|p| p.value.trim().to_owned());
        let rid = doc.first(c, "RECURRENCE-ID").and_then(|i| doc.prop(i));
        event_key(uid.as_deref(), rid) == key
    });
    Some(found)
}

/// The text of a `RECURRENCE-ID` or `EXDATE` value of the series `master`
/// at frame `key`, in the series' own form.
fn master_form(
    doc: &Doc<'_>,
    zones: &Zones<'_>,
    master: usize,
) -> Result<(Form, Moment), NotEditable> {
    let p = doc
        .first(master, "DTSTART")
        .and_then(|i| doc.prop(i))
        .ok_or(NotEditable::Unreadable)?;
    let m = moment(p, zones).ok_or(NotEditable::Unreadable)?;
    let form = form_of(p, &m).ok_or(NotEditable::Unreadable)?;
    Ok((form, m))
}

/// The item `raw` with a changed occurrence of the series with key `key` at
/// frame time `occurrence` added (a copy of the series' event without its
/// rule, at that time; `now` its `DTSTAMP`), and the new occurrence's key.
/// The caller has checked that `occurrence` is one of the series'.
///
/// # Errors
///
/// Why it cannot be done.
pub fn with_override(
    raw: &[u8],
    key: &str,
    occurrence: i64,
    now: i64,
) -> Result<(Vec<u8>, String), NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    if t.rid.is_some()
        || doc.first(t.comp, "RRULE").is_none() && doc.first(t.comp, "RDATE").is_none()
    {
        return Err(NotEditable::NotAnOccurrence);
    }
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let (form, start) = master_form(&doc, &zones, t.comp)?;
    // An override for it already: the caller should have used it.
    let rid_key = |c: usize| -> Option<i64> {
        let p = doc.first(c, "RECURRENCE-ID").and_then(|i| doc.prop(i))?;
        let m = moment(p, &zones)?;
        Some(to_frame(
            &m,
            start.kind,
            start.zone.as_ref(),
            start.tz.as_ref(),
        ))
    };
    if overrides_of(&doc, t.comp)
        .into_iter()
        .any(|c| rid_key(c) == Some(occurrence))
    {
        return Err(NotEditable::NotAnOccurrence);
    }
    let comp = doc.component(t.comp);
    // The occurrence's end: the series' length from this start.
    let read = read_event(&doc, &zones, t.comp, EditScope::Series, "").or_else(|e| match e {
        // The meeting and cancelled checks are the caller's.
        NotEditable::Meeting | NotEditable::Cancelled => {
            read_event(&doc, &zones, t.comp, EditScope::Series, &own_of(&comp))
        }
        other => Err(other),
    })?;
    let end_form = read.end_form.clone().unwrap_or_else(|| form.clone());
    let (end_local, end_form) = if start.kind == Kind::Date {
        let first = start.local.div_euclid(DAY);
        let last = day_of(&read.editor.fields.end_date).unwrap_or(first);
        (occurrence + (last - first + 1) * DAY, Form::Date)
    } else {
        let s0 = instant(start.local, start.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
        let end0_zone = zone_of(read.editor.fields.end_zone.as_deref());
        let stored_end = day_of(&read.editor.fields.end_date)
            .zip(time_of(&read.editor.fields.end_time))
            .map(|(d, s)| d * DAY + s)
            .ok_or(NotEditable::Unreadable)?;
        let e0 = instant(stored_end, end0_zone.as_ref()).ok_or(NotEditable::Unreadable)?;
        let length = (e0 - s0).max(0);
        let s = instant(occurrence, start.tz.as_ref()).ok_or(NotEditable::Unreadable)?;
        let end_local = match &end0_zone {
            Some(z) => to_local(s + length, z).ok_or(NotEditable::Unreadable)?,
            None => occurrence + length,
        };
        (end_local, end_form)
    };
    let mut block: Vec<u8> = Vec::new();
    let eol = doc.eol;
    let stamp_line = fold(&format!("DTSTAMP:{}", crate::dav::xml::ical_utc(now)), eol);
    // The new changed day always has a `DTSTAMP` (RFC 5545), also when the
    // series has none.
    let has_stamp = doc.first(t.comp, "DTSTAMP").is_some();
    let master = doc
        .comps
        .get(t.comp)
        .cloned()
        .ok_or(NotEditable::Unreadable)?;
    for i in master.begin..=master.end {
        let Some(line) = doc.lines.get(i) else {
            continue;
        };
        let name = line.prop.as_ref().map_or("", |p| p.name.as_str());
        match line.role {
            Role::Prop(c) if c == t.comp => match name {
                "RRULE" | "RDATE" | "EXDATE" | "EXRULE" | "DURATION" | "DTEND" => {}
                "DTSTART" => {
                    block.extend_from_slice(
                        fold(&form.write("DTSTART", occurrence), eol).as_bytes(),
                    );
                    block.extend_from_slice(
                        fold(&end_form.write("DTEND", end_local), eol).as_bytes(),
                    );
                    block.extend_from_slice(
                        fold(&form.write("RECURRENCE-ID", occurrence), eol).as_bytes(),
                    );
                    if !has_stamp {
                        block.extend_from_slice(stamp_line.as_bytes());
                    }
                }
                "DTSTAMP" => block.extend_from_slice(stamp_line.as_bytes()),
                _ => block.extend_from_slice(&doc.line_bytes(i)),
            },
            _ => block.extend_from_slice(&doc.line_bytes(i)),
        }
    }
    doc.insert_after(master.end, Written::Raw(block));
    let out = doc.render();
    let uid = t.uid.clone();
    // The new occurrence's key, as the index makes it.
    let rid_line = form.write("RECURRENCE-ID", occurrence);
    let rid = ical::content_line(&rid_line).ok_or(NotEditable::Unreadable)?;
    Ok((out, event_key(uid.as_deref(), Some(&rid))))
}

/// The organizer's address of `c` (so a series' own copy is not a meeting).
fn own_of(c: &Component) -> String {
    c.first("ORGANIZER").map_or_default(address)
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

fn problem(field: &str, code: &'static str, message: &str) -> FieldProblem {
    FieldProblem {
        field: field.to_owned(),
        code,
        message: message.to_owned(),
    }
}

fn check_text(out: &mut Vec<FieldProblem>, field: &str, text: &str, max: usize, lines: bool) {
    if text.chars().any(|c| refused_char(c, lines)) {
        out.push(problem(
            field,
            "control_characters",
            "Remove the control characters (such as tabs or line breaks) from this field.",
        ));
    } else if text.chars().count() > max {
        out.push(problem(
            field,
            "too_long",
            "This is longer than WeMailIt saves.",
        ));
    }
}

/// The start and end of `f` as local seconds and instants, when the dates,
/// times and zones read.
struct Span {
    start_local: i64,
    end_local: i64,
    start_instant: i64,
    end_instant: i64,
}

fn span_of(f: &EventFields) -> Option<Span> {
    let sd = day_of(&f.start_date)?;
    let ed = day_of(&f.end_date)?;
    if f.all_day {
        return Some(Span {
            start_local: sd * DAY,
            end_local: (ed + 1) * DAY,
            start_instant: sd * DAY,
            end_instant: (ed + 1) * DAY,
        });
    }
    let sl = sd * DAY + time_of(&f.start_time)?;
    let el = ed * DAY + time_of(&f.end_time)?;
    let sz = zone_of(f.start_zone.as_deref());
    let ez = zone_of(f.end_zone.as_deref());
    if f.start_zone.is_some() != sz.is_some() || f.end_zone.is_some() != ez.is_some() {
        return None;
    }
    // A floating start with a zoned end (or the other way) compares as UTC.
    Some(Span {
        start_local: sl,
        end_local: el,
        start_instant: instant(sl, sz.as_ref())?,
        end_instant: instant(el, ez.as_ref())?,
    })
}

/// Whether zone `name` may be saved: a known zone, "UTC", or the one stored
/// (`stored`: `None` for a new event, `Some(None)` for a floating one).
#[allow(clippy::option_option)] // new event, floating, or a zone: three cases
fn zone_ok(name: Option<&str>, stored: Option<Option<&str>>) -> bool {
    match name {
        None => stored == Some(None),
        Some("UTC") => true,
        Some(n) => known_zone(n) || stored == Some(Some(n)),
    }
}

/// What is wrong with `fields` (normalized) for a new event (`stored`
/// `None`) or a change of the event the editor read as `stored`.
#[allow(clippy::too_many_lines)] // one field after another
pub fn check(stored: Option<&Editor>, fields: &EventFields) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    let locked = |f: &str| stored.is_some_and(|s| s.locked.contains(&f));
    let base = stored.map(|s| &s.fields);
    // Locked fields must stay as they are.
    if let Some(b) = base {
        let same_time = b.all_day == fields.all_day
            && b.start_date == fields.start_date
            && b.start_time == fields.start_time
            && b.start_zone == fields.start_zone;
        let same_end = b.end_date == fields.end_date
            && b.end_time == fields.end_time
            && b.end_zone == fields.end_zone;
        for (field, same) in [
            ("summary", b.summary == fields.summary),
            ("location", b.location == fields.location),
            ("description", b.description == fields.description),
            ("start", same_time),
            ("end", same_end),
            ("allDay", b.all_day == fields.all_day),
            ("repeat", b.repeat == fields.repeat),
            ("reminder", b.reminder == fields.reminder),
        ] {
            if locked(field) && !same {
                out.push(problem(
                    field,
                    "not_editable",
                    "WeMailIt cannot change this field of this event.",
                ));
            }
        }
    }
    // A change is checked only where it differs from the stored event, so
    // an event made elsewhere that WeMailIt would not make (no title, no
    // end, outside the years) can still have its other fields changed.
    let differs = |same: &dyn Fn(&EventFields) -> bool| base.is_none_or(|b| !same(b));
    let summary_changed = differs(&|b| b.summary == fields.summary);
    if summary_changed && fields.summary.trim().is_empty() {
        out.push(problem("summary", "required", "Enter a title."));
    }
    if !locked("summary") && summary_changed {
        check_text(
            &mut out,
            "summary",
            &fields.summary,
            MAX_SUMMARY_CHARS,
            false,
        );
    }
    if !locked("location") && differs(&|b| b.location == fields.location) {
        check_text(
            &mut out,
            "location",
            &fields.location,
            MAX_SUMMARY_CHARS,
            false,
        );
    }
    if !locked("description") && differs(&|b| b.description == fields.description) {
        check_text(
            &mut out,
            "description",
            &fields.description,
            MAX_DESCRIPTION_CHARS,
            true,
        );
    }
    if differs(&|b| same_times(b, fields)) {
        check_times(&mut out, base, fields);
    }
    if differs(&|b| b.reminder == fields.reminder) {
        if let Some(r) = fields.reminder {
            if !(-MAX_REMINDER_AFTER..=MAX_REMINDER_BEFORE).contains(&r) {
                out.push(problem(
                    "reminder",
                    "reminder",
                    "Choose a reminder from four weeks before to a day after the start.",
                ));
            }
        }
    }
    match &fields.repeat {
        Repeat::None => {
            if base.is_some_and(|b| b.repeat != Repeat::None)
                && stored.is_some_and(|s| !s.changed_days.is_empty())
            {
                out.push(problem(
                    "repeat",
                    "series_exceptions",
                    "Some days of this series were changed on their own, so it cannot stop \
                     repeating here. Delete those days first, or change it in SOGo.",
                ));
            }
        }
        Repeat::Kept => {
            if base.is_none_or(|b| b.repeat != Repeat::Kept) {
                out.push(problem("repeat", "repeat", "Choose how the event repeats."));
            }
        }
        Repeat::Rule(rule) => {
            // The rule's end is checked against the start, so a new start
            // date checks it again.
            if differs(&|b| b.repeat == fields.repeat && b.start_date == fields.start_date) {
                check_rule(&mut out, rule, fields);
            }
        }
    }
    if let (Some(s), Some(b)) = (stored, base) {
        if s.scope == EditScope::Series
            && b.all_day != fields.all_day
            && (!s.changed_days.is_empty() || s.removed_days > 0)
        {
            out.push(problem(
                "allDay",
                "series_exceptions",
                "Some days of this series were changed or left out on their own, so All Day \
                 cannot be changed for the whole series.",
            ));
        }
        if s.scope == EditScope::Occurrence && fields.repeat != b.repeat {
            out.push(problem(
                "repeat",
                "not_editable",
                "The repeat is set for the whole series.",
            ));
        }
    }
    out
}

/// Whether `text` reads as an address WeMailIt invites: `local@domain`,
/// no spaces, quotes, brackets or control characters, at most 254 octets.
pub fn attendee_address_ok(text: &str) -> bool {
    const SPECIALS: &[char] = &['<', '>', '(', ')', '[', ']', '\\', ',', ';', ':', '"', '@'];
    if text.is_empty() || text.len() > 254 || text.chars().any(|c| refused_char(c, false)) {
        return false;
    }
    let Some((local, domain)) = text.rsplit_once('@') else {
        return false;
    };
    let atom = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.ends_with('.')
            && !s.contains("..")
            && !s
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c))
    };
    atom(local)
        && atom(domain)
        && domain.contains('.')
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

/// What is wrong with the attendees of `fields` (normalized) for a new
/// event (`stored` `None`) or a change of `stored`; `own` is the organizer
/// (the account), never an attendee. Only checked when they changed.
pub fn check_attendees(
    stored: Option<&Editor>,
    fields: &EventFields,
    own: &str,
) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    let base = stored.map(|s| &s.fields);
    if base.is_some_and(|b| b.attendees == fields.attendees) {
        return out;
    }
    if stored.is_some_and(|s| s.locked.contains(&"attendees")) {
        out.push(problem(
            "attendees",
            "not_editable",
            "WeMailIt cannot change the people invited to this event.",
        ));
        return out;
    }
    if fields.attendees.len() > super::MAX_ATTENDEES {
        out.push(problem(
            "attendees",
            "too_many",
            &format!(
                "Invite at most {} people from WeMailIt.",
                super::MAX_ATTENDEES
            ),
        ));
        return out;
    }
    let mut seen: Vec<String> = Vec::with_capacity(fields.attendees.len());
    for a in &fields.attendees {
        let shown = clean_line(a, 254);
        if !attendee_address_ok(a) {
            out.push(problem(
                "attendees",
                "invalid_address",
                &format!("Correct or remove {shown}: it is not an email address."),
            ));
            continue;
        }
        let lower = a.to_lowercase();
        if !own.trim().is_empty() && lower == own.trim().to_lowercase() {
            out.push(problem(
                "attendees",
                "own_address",
                &format!("Remove {shown}: you are the organizer."),
            ));
        } else if seen.contains(&lower) {
            out.push(problem(
                "attendees",
                "duplicate",
                &format!("{shown} is invited twice."),
            ));
        } else {
            seen.push(lower);
        }
    }
    out
}

/// Whether the times of `a` and `b` (dates, times, zones, All Day) are the
/// same.
fn same_times(a: &EventFields, b: &EventFields) -> bool {
    a.all_day == b.all_day
        && a.start_date == b.start_date
        && a.start_time == b.start_time
        && a.start_zone == b.start_zone
        && a.end_date == b.end_date
        && a.end_time == b.end_time
        && a.end_zone == b.end_zone
}

/// The checks of the times of `fields` (changed from `base`, or new).
#[allow(clippy::too_many_lines)] // one time part after another
fn check_times(out: &mut Vec<FieldProblem>, base: Option<&EventFields>, fields: &EventFields) {
    let stored_start_zone = base.map(|b| b.start_zone.as_deref());
    let stored_end_zone = base.map(|b| b.end_zone.as_deref());
    let mut times_ok = true;
    if day_of(&fields.start_date).is_none() {
        out.push(problem("startDate", "date", "Enter a date (1900 to 2200)."));
        times_ok = false;
    }
    if day_of(&fields.end_date).is_none() {
        out.push(problem("endDate", "date", "Enter a date (1900 to 2200)."));
        times_ok = false;
    }
    if !fields.all_day {
        if time_of(&fields.start_time).is_none() {
            out.push(problem("startTime", "time", "Enter a time (HH:MM)."));
            times_ok = false;
        }
        if time_of(&fields.end_time).is_none() {
            out.push(problem("endTime", "time", "Enter a time (HH:MM)."));
            times_ok = false;
        }
        if !zone_ok(fields.start_zone.as_deref(), stored_start_zone) {
            out.push(problem(
                "startZone",
                "time_zone",
                "Choose a time zone from the list.",
            ));
            times_ok = false;
        }
        if !zone_ok(fields.end_zone.as_deref(), stored_end_zone) {
            out.push(problem(
                "endZone",
                "time_zone",
                "Choose a time zone from the list.",
            ));
            times_ok = false;
        }
        if fields.start_zone.is_none() != fields.end_zone.is_none() {
            out.push(problem(
                "endZone",
                "time_zone",
                "Give both times a time zone, or neither.",
            ));
            times_ok = false;
        }
    }
    let span = if times_ok { span_of(fields) } else { None };
    if let Some(s) = &span {
        if !fields.all_day {
            if skipped(
                s.start_local,
                zone_of(fields.start_zone.as_deref()).as_ref(),
            ) {
                out.push(problem(
                    "startTime",
                    "skipped_time",
                    "This time does not exist on that day: the clocks change. Choose another time.",
                ));
            }
            if skipped(s.end_local, zone_of(fields.end_zone.as_deref()).as_ref()) {
                out.push(problem(
                    "endTime",
                    "skipped_time",
                    "This time does not exist on that day: the clocks change. Choose another time.",
                ));
            }
        }
        let wrong = if fields.all_day {
            s.end_local <= s.start_local
        } else {
            s.end_instant <= s.start_instant
        };
        if wrong {
            out.push(problem(
                "endTime",
                "end_before_start",
                "The end must be after the start.",
            ));
        } else if s.end_instant - s.start_instant > MAX_EVENT_DAYS * DAY {
            out.push(problem(
                "endDate",
                "too_long",
                "An event can last at most ten years.",
            ));
        }
    }
}

fn check_rule(out: &mut Vec<FieldProblem>, rule: &RepeatRule, f: &EventFields) {
    let bad = |out: &mut Vec<FieldProblem>, message: &str| {
        out.push(problem("repeat", "repeat", message));
    };
    if !(1..=MAX_REPEAT_INTERVAL).contains(&rule.interval) {
        bad(out, "Repeat every 1 to 99 days, weeks, months or years.");
    }
    match rule.frequency {
        RepeatFrequency::Daily | RepeatFrequency::Yearly => {
            if !rule.by_day.is_empty() || !rule.by_month_day.is_empty() {
                bad(out, "Choose how the event repeats.");
            }
        }
        RepeatFrequency::Weekly => {
            if rule.by_day.is_empty() {
                bad(out, "Choose at least one day of the week.");
            } else if rule.by_day.len() > 7
                || !rule.by_day.iter().all(|d| plain_day(d))
                || !rule.by_month_day.is_empty()
            {
                bad(out, "Choose how the event repeats.");
            }
        }
        RepeatFrequency::Monthly => {
            let ok = match (rule.by_day.as_slice(), rule.by_month_day.as_slice()) {
                ([], [d]) => (1..=31).contains(d),
                ([d], []) => ordinal_day(d).is_some(),
                ([], []) => true,
                _ => false,
            };
            if !ok {
                bad(out, "Choose how the event repeats.");
            }
        }
    }
    if rule.count.is_some() && rule.until.is_some() {
        bad(out, "Choose one end: on a date or after a number of times.");
    }
    if let Some(n) = rule.count {
        if !(1..=MAX_REPEAT_COUNT).contains(&n) {
            bad(out, "Repeat 1 to 999 times.");
        }
    }
    if let Some(u) = &rule.until {
        match (day_of(u), day_of(&f.start_date)) {
            (Some(u), Some(s)) if u < s => bad(out, "The last date must not be before the start."),
            (None, _) => bad(out, "Enter the last date (1900 to 2200)."),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// What applying a change did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// Nothing differs: nothing to write.
    Unchanged,
    /// The item as it is to be written.
    Changed(Vec<u8>),
}

/// The `RRULE` value of `rule` for a series starting with `f`.
fn rule_value(rule: &RepeatRule, f: &EventFields, form: &Form) -> String {
    use std::fmt::Write as _;
    let mut v = format!("FREQ={}", rule.frequency.rrule());
    if rule.interval > 1 {
        let _ = write!(v, ";INTERVAL={}", rule.interval);
    }
    if !rule.by_day.is_empty() {
        v.push_str(";BYDAY=");
        v.push_str(&rule.by_day.join(","));
    }
    if let Some(d) = rule.by_month_day.first() {
        let _ = write!(v, ";BYMONTHDAY={d}");
    }
    if let Some(n) = rule.count {
        let _ = write!(v, ";COUNT={n}");
    }
    if let Some(day) = rule.until.as_deref().and_then(day_of) {
        let _ = write!(
            v,
            ";UNTIL={}",
            until_text(day, form, f.start_zone.as_deref())
        );
    }
    v
}

/// The `UNTIL` value ending a series on day `day` (its frame) for a start
/// written in `form` (zone `zone`): a `DATE` for an all-day series, else the
/// day's last second (floating, or UTC as RFC 5545 asks of a zoned start).
fn until_text(day: i64, form: &Form, zone: Option<&str>) -> String {
    let last = day * DAY + DAY - 1;
    match form {
        Form::Date => ical_date(day),
        Form::Floating => ical_local(last),
        Form::Utc => format!("{}Z", ical_local(last)),
        Form::Zoned(_) => {
            let z = zone_of(zone);
            let at = z.as_ref().and_then(|z| to_instant(last, z)).unwrap_or(last);
            format!("{}Z", ical_local(at))
        }
    }
}

/// Whether the rule `value` sets times of its own (`BYHOUR`, `BYMINUTE`,
/// `BYSECOND`, or repeats within a day): its occurrences do not keep the
/// start's time of day, and an all-day start may not have it.
fn rule_sets_times(value: &str) -> bool {
    rule_parts(value).iter().any(|(k, v)| {
        matches!(k.as_str(), "BYHOUR" | "BYMINUTE" | "BYSECOND")
            || (k == "FREQ"
                && matches!(
                    v.to_ascii_uppercase().as_str(),
                    "HOURLY" | "MINUTELY" | "SECONDLY"
                ))
    })
}

/// Whether the rule `value` has an `UNTIL` WeMailIt cannot read for a series
/// starting at `start`.
fn until_unreadable(value: &str, start: &Moment) -> bool {
    rule_parts(value)
        .iter()
        .any(|(k, v)| k == "UNTIL" && until_day(v, start).is_none())
}

/// The rule made elsewhere `value` of a series moved from `old` by
/// `day_delta` days, with every other part as written: its `UNTIL` (if
/// any) moved by the same days, keeping the last occurrence, and written in
/// the form the new start needs (`form`, zone `zone`: a `DATE` for an
/// all-day start, else a date-time). `None` when it cannot be read.
fn moved_until(
    value: &str,
    old: &Moment,
    form: &Form,
    zone: Option<&str>,
    day_delta: i64,
) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for part in value.split(';') {
        match part.split_once('=') {
            Some((k, v)) if k.trim().eq_ignore_ascii_case("UNTIL") => {
                let last = until_day(v.trim(), old)? + day_delta;
                out.push(format!("UNTIL={}", until_text(last, form, zone)));
            }
            _ => out.push(part.to_owned()),
        }
    }
    Some(out.join(";"))
}

/// A `TRIGGER` duration for a reminder `before` minutes before the start.
fn trigger(before: i32) -> String {
    let (sign, m) = if before >= 0 {
        ("-", before)
    } else {
        ("", -before)
    };
    if m == 0 {
        "PT0S".to_owned()
    } else if m % 1440 == 0 {
        format!("{sign}P{}D", m / 1440)
    } else if m % 60 == 0 {
        format!("{sign}PT{}H", m / 60)
    } else {
        format!("{sign}PT{m}M")
    }
}

fn alarm_lines(before: i32) -> Vec<String> {
    vec![
        "BEGIN:VALARM".to_owned(),
        "ACTION:DISPLAY".to_owned(),
        "DESCRIPTION:Reminder".to_owned(),
        format!("TRIGGER:{}", trigger(before)),
        "END:VALARM".to_owned(),
    ]
}

/// The form a start or end of `f` is written in: `stored` (the form read)
/// is kept while the zone is the same, so a zone's `TZID` stays as written.
fn new_form(all_day: bool, zone: Option<&str>, stored: Option<(&Form, Option<&str>)>) -> Form {
    if all_day {
        return Form::Date;
    }
    if let Some((form, stored_zone)) = stored {
        if form.kind() != Kind::Date && stored_zone == zone {
            return form.clone();
        }
    }
    match zone {
        None => Form::Floating,
        Some("UTC") => Form::Utc,
        Some(z) => Form::Zoned(z.to_owned()),
    }
}

/// The `VTIMEZONE` lines of IANA zone `name` for events around year `year`.
///
/// - A zone whose two changes of that year follow a yearly rule that next
///   year keeps: one `STANDARD` and one `DAYLIGHT` with that rule.
/// - Any other zone (no changes, one, more than two, or changes that move
///   from year to year): the offset in force before, then one observance
///   per change from the year before to three years after, so every time of
///   those years has its offset (a zone that has none is one fixed
///   observance).
#[allow(clippy::too_many_lines)] // the observances, written out in order
pub(crate) fn vtimezone(name: &str, year: i32) -> Option<Vec<String>> {
    let tz = TimeZone::get(name).ok()?;
    let y = i16::try_from(year).ok()?;
    // Never `jiff::civil::date`, which panics past 9999 (security review
    // F2): a year near the end of the range gives `None`.
    let jan1 = |y: i16| -> Option<jiff::Timestamp> {
        Some(
            jiff::civil::Date::new(y, 1, 1)
                .ok()?
                .to_zoned(TimeZone::UTC)
                .ok()?
                .timestamp(),
        )
    };
    let from = jan1(y)?;
    let to = jan1(y.checked_add(1)?)?;
    let next_to = jan1(y.checked_add(2)?)?;
    let this_year: Vec<_> = tz
        .following(from)
        .take_while(|t| t.timestamp() < to)
        .take(4)
        .collect();
    let next_year: Vec<_> = tz
        .following(to)
        .take_while(|t| t.timestamp() < next_to)
        .take(4)
        .collect();
    let clean_abbr = |a: &str| -> String {
        a.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'))
            .take(16)
            .collect()
    };
    let offset_text = |secs: i32| {
        let sign = if secs < 0 { '-' } else { '+' };
        let a = secs.unsigned_abs();
        if a.is_multiple_of(60) {
            format!("{sign}{:02}{:02}", a / 3600, (a / 60) % 60)
        } else {
            format!("{sign}{:02}{:02}{:02}", a / 3600, (a / 60) % 60, a % 60)
        }
    };
    // The offset just before instant `t`.
    let offset_before = |t: jiff::Timestamp| -> Option<i32> {
        Some(
            tz.to_offset(t.checked_sub(jiff::SignedDuration::from_secs(1)).ok()?)
                .seconds(),
        )
    };
    // A change's day as a yearly rule: month, weekday, ordinal (-1: last).
    let rule_of = |local: i64, y: i32| {
        let day = local.div_euclid(DAY);
        let (_, m, d) = super::time::civil_from_days(day);
        let wd = super::time::weekday(day);
        let ordinal: i32 = if d + 7 > days_in_month(y, m) {
            -1
        } else {
            i32::try_from((d - 1) / 7 + 1).unwrap_or(1)
        };
        (m, wd, ordinal, local.rem_euclid(DAY))
    };
    let mut out = vec!["BEGIN:VTIMEZONE".to_owned(), format!("TZID:{name}")];
    let mut observance =
        |dst: bool, start: String, rule: Option<String>, from: i32, to: i32, abbr: &str| {
            let kind = if dst { "DAYLIGHT" } else { "STANDARD" };
            out.push(format!("BEGIN:{kind}"));
            out.push(format!("DTSTART:{start}"));
            if let Some(r) = rule {
                out.push(r);
            }
            out.push(format!("TZOFFSETFROM:{}", offset_text(from)));
            out.push(format!("TZOFFSETTO:{}", offset_text(to)));
            out.push(format!("TZNAME:{}", clean_abbr(abbr)));
            out.push(format!("END:{kind}"));
        };
    // The yearly rules, when both changes of the year follow one that next
    // year keeps.
    let mut ruled: Vec<(i64, String, i32, i32, bool, String)> = Vec::new();
    if this_year.len() == 2 {
        for t in &this_year {
            let before = offset_before(t.timestamp())?;
            let local = t.timestamp().as_second() + i64::from(before);
            let rule = rule_of(local, year);
            let kept = next_year.iter().any(|n| {
                let nl = n.timestamp().as_second() + i64::from(before);
                rule_of(nl, year + 1) == rule
            });
            if !kept {
                ruled.clear();
                break;
            }
            let (m, wd, ordinal, _) = rule;
            let codes = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
            let code = codes.get(usize::from(wd)).copied().unwrap_or("SU");
            ruled.push((
                local,
                format!("RRULE:FREQ=YEARLY;BYMONTH={m};BYDAY={ordinal}{code}"),
                before,
                t.offset().seconds(),
                t.dst().is_dst(),
                t.abbreviation().to_owned(),
            ));
        }
    }
    if ruled.len() == 2 {
        for (local, rule, before, after, dst, abbr) in ruled {
            observance(dst, ical_local(local), Some(rule), before, after, &abbr);
        }
    } else {
        let first = jan1(y.checked_sub(1)?)?;
        let last = jan1(y.checked_add(4)?)?;
        let info = tz.to_offset_info(first);
        let off = info.offset().seconds();
        observance(
            info.dst().is_dst(),
            "19700101T000000".to_owned(),
            None,
            off,
            off,
            info.abbreviation(),
        );
        for t in tz
            .following(first)
            .take_while(|t| t.timestamp() < last)
            .take(64)
        {
            let before = offset_before(t.timestamp())?;
            let local = t.timestamp().as_second() + i64::from(before);
            observance(
                t.dst().is_dst(),
                ical_local(local),
                None,
                before,
                t.offset().seconds(),
                t.abbreviation(),
            );
        }
    }
    out.push("END:VTIMEZONE".to_owned());
    Some(out)
}

/// Adds a `VTIMEZONE` for each IANA zone of `forms` the item does not
/// have yet (before its first `VEVENT`).
fn add_zones(doc: &mut Doc<'_>, forms: &[&Form], year: i32) {
    let have: Vec<String> = doc
        .children(0, "VTIMEZONE")
        .into_iter()
        .filter_map(|c| doc.first(c, "TZID"))
        .filter_map(|i| doc.prop(i).map(|p| p.value.trim().to_owned()))
        .collect();
    let Some(at) = doc
        .events()
        .first()
        .and_then(|c| doc.comps.get(*c))
        .map(|c| c.begin)
    else {
        return;
    };
    let mut added: Vec<&str> = Vec::new();
    for f in forms {
        if let Form::Zoned(z) = f {
            if have.iter().any(|h| h == z) || added.contains(&z.as_str()) {
                continue;
            }
            if let Some(lines) = vtimezone(z, year) {
                for l in lines {
                    doc.insert_before(at, Written::Line(l));
                }
                added.push(z);
            }
        }
    }
}

/// The time properties of an event that take a zone.
const ZONED_TIMES: [&str; 5] = ["DTSTART", "DTEND", "RECURRENCE-ID", "EXDATE", "RDATE"];

/// Whether `value` is a date with a time and no zone (`YYYYMMDDTHHMMSS`).
fn floating_value(value: &str) -> bool {
    matches!(super::time::parse_date_time(value.trim()), Some((_, false)))
}

/// The years a floating time of a subscribed calendar is placed in the
/// calendar's zone: an item with a floating time outside them is kept as
/// written (security review F2).
const CALENDAR_ZONE_YEARS: std::ops::RangeInclusive<i32> = 1900..=2200;

/// The years of property `i` of `doc` when it is a floating date and time
/// (or a list of them): no `TZID`, no other `VALUE`, every value without
/// `Z`; `None` otherwise.
fn floating_years(doc: &Doc<'_>, i: usize) -> Option<Vec<i32>> {
    let p = doc.prop(i)?;
    let plain_value = p
        .param("VALUE")
        .is_none_or(|v| v.eq_ignore_ascii_case("DATE-TIME"));
    let values: Vec<&str> = ical::split_list(&p.value).collect();
    if p.param("TZID").is_some()
        || !plain_value
        || values.is_empty()
        || !values.iter().all(|v| floating_value(v))
    {
        return None;
    }
    values
        .iter()
        .map(|v| v.trim().get(..4).and_then(|y| y.parse().ok()))
        .collect()
}

/// Item `raw` of a subscribed calendar with its floating times placed in
/// `zone`, the calendar's own (`X-WR-TIMEZONE`, an IANA zone WeMailIt
/// knows), and the item gets that zone's `VTIMEZONE` (as a new event does).
/// A time is floating when written as a date and time without a `TZID` (nor
/// `Z`, nor another `VALUE`). In each event directly in the `VCALENDAR`:
///
/// - a floating `DTSTART` gets `TZID=zone`, and so do the event's floating
///   `DTEND`, `EXDATE` and `RDATE`, but only then: next to a zoned start
///   they are read in the start's zone, and stay so (code review F2);
/// - a floating `RECURRENCE-ID` gets it only when the series' start (the
///   event without `RECURRENCE-ID`; the override's own when the item has
///   none) was floating, so a changed occurrence keeps its link.
///
/// Dates (all-day), UTC and zoned times are kept as written, and so is
/// every other line (a floating `UNTIL` of a rule too: WeMailIt reads it in
/// the start's zone). `None` when nothing is floating, the zone is not
/// known, a floating time is outside [`CALENDAR_ZONE_YEARS`], or the item
/// cannot be read: it is then kept as it is (floating).
pub fn with_calendar_zone(raw: &[u8], zone: &str) -> Option<Vec<u8>> {
    if !known_zone(zone) {
        return None;
    }
    let mut doc = Doc::parse(raw).ok()?;
    let param = format!("TZID={}", tzid_param(zone));
    let events = doc.events();
    let floating_start =
        |doc: &Doc<'_>, c: usize| doc.first(c, "DTSTART").and_then(|i| floating_years(doc, i));
    let master = events
        .iter()
        .copied()
        .find(|c| doc.first(*c, "RECURRENCE-ID").is_none());
    let series_floating = master.map(|m| floating_start(&doc, m).is_some());
    let mut chosen: Vec<usize> = Vec::new();
    let mut years: Vec<i32> = Vec::new();
    for &c in &events {
        let own_floating = floating_start(&doc, c).is_some();
        for name in ZONED_TIMES {
            let follows = if name == "RECURRENCE-ID" {
                series_floating.unwrap_or(own_floating)
            } else {
                own_floating
            };
            if !follows {
                continue;
            }
            for i in doc.props(c, name) {
                if let Some(ys) = floating_years(&doc, i) {
                    years.extend(ys);
                    chosen.push(i);
                }
            }
        }
    }
    if chosen.is_empty() || !years.iter().all(|y| CALENDAR_ZONE_YEARS.contains(y)) {
        return None;
    }
    let mut changed = false;
    for i in chosen {
        if let Some(text) = doc.with_param(i, &param) {
            doc.set(i, Edit::Replace(text));
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let form = Form::Zoned(zone.to_owned());
    let year = years.first().copied()?;
    add_zones(&mut doc, &[&form], year);
    Some(doc.render())
}

/// Moves every `EXDATE` of the series `master` and every changed
/// occurrence's `RECURRENCE-ID` by `delta` seconds (wall clock, in the
/// series' frame), written in `form`. A list of days (`EXDATE;VALUE=DATE`)
/// or a day (`RECURRENCE-ID;VALUE=DATE`) of a timed series stays a day and
/// moves by `day_delta`, the days between the old and the new start's day
/// (an hour earlier on the same day moves no day; 23:30 to 00:30 moves one).
fn move_exceptions(
    doc: &mut Doc<'_>,
    zones: &Zones<'_>,
    master: usize,
    old: &Moment,
    form: &Form,
    (delta, day_delta): (i64, i64),
) {
    let frame = |m: &Moment| to_frame(m, old.kind, old.zone.as_ref(), old.tz.as_ref());
    for i in doc.props(master, "EXDATE") {
        let Some(p) = doc.prop(i).cloned() else {
            continue;
        };
        let date_list = p
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
        let mut values: Vec<i64> = Vec::new();
        for v in ical::split_list(&p.value) {
            if let Some(m) = moment_of(v, &p, zones) {
                values.push(if date_list && old.kind != Kind::Date {
                    (m.local.div_euclid(DAY) + day_delta) * DAY
                } else {
                    frame(&m) + delta
                });
            }
        }
        let line = if date_list && old.kind != Kind::Date {
            Form::Date.write_list("EXDATE", &values)
        } else {
            form.write_list("EXDATE", &values)
        };
        doc.set(i, Edit::Replace(line));
    }
    for o in overrides_of(doc, master) {
        let Some(i) = doc.first(o, "RECURRENCE-ID") else {
            continue;
        };
        let Some(m) = doc.prop(i).and_then(|p| moment(p, zones)) else {
            continue;
        };
        // A day (`VALUE=DATE`) of a timed series stays a day and moves as
        // the date exceptions do, so the changed day keeps its link.
        let line = if m.kind == Kind::Date && old.kind != Kind::Date {
            Form::Date.write("RECURRENCE-ID", (m.local.div_euclid(DAY) + day_delta) * DAY)
        } else {
            form.write("RECURRENCE-ID", frame(&m) + delta)
        };
        doc.set(i, Edit::Replace(line));
    }
}

/// Sets `DTSTAMP` and `LAST-MODIFIED` of `c` to `now`, and bumps its
/// `SEQUENCE` for a `significant` change only (RFC 5546 2.1.4: the times,
/// the repeat, the place; [`sends_updates`]).
fn stamp(doc: &mut Doc<'_>, c: usize, now: i64, significant: bool) {
    let utc = crate::dav::xml::ical_utc(now);
    doc.set_or_add(c, "DTSTAMP", &utc);
    doc.set_or_add(c, "LAST-MODIFIED", &utc);
    if !significant {
        return;
    }
    let next = doc
        .first(c, "SEQUENCE")
        .and_then(|i| doc.prop(i))
        .and_then(|p| p.value.trim().parse::<i64>().ok())
        .map_or(1, |n| n.saturating_add(1).max(1));
    doc.set_or_add(c, "SEQUENCE", &next.to_string());
}

/// Sets the text property `name` of `c` to `text` (removed when empty).
fn set_text(doc: &mut Doc<'_>, c: usize, name: &str, text: &str) {
    let lines = doc.props(c, name);
    if text.is_empty() {
        for i in lines {
            doc.set(i, Edit::Remove);
        }
    } else {
        doc.set_or_add(c, name, &escape(text));
    }
}

/// Writes the change from `stored` (what [`editor`] read for the event with
/// key `key` of `raw`) to `fields` (normalized and [`check`]ed) into the
/// item, line by line; `now` for its stamps.
///
/// # Errors
///
/// Why the event cannot be changed (as [`editor`]).
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one field after another
pub fn apply(
    raw: &[u8],
    key: &str,
    stored: &Editor,
    fields: &EventFields,
    now: i64,
    own: &str,
) -> Result<Applied, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let read = read_event(&doc, &zones, t.comp, scope_of(&doc, &t), own)?;
    if read.editor != *stored {
        return Err(NotEditable::Unreadable);
    }
    let b = &stored.fields;
    if b == fields {
        return Ok(Applied::Unchanged);
    }
    let c = t.comp;
    if b.summary != fields.summary {
        set_text(&mut doc, c, "SUMMARY", &fields.summary);
    }
    if b.location != fields.location {
        set_text(&mut doc, c, "LOCATION", &fields.location);
    }
    if b.description != fields.description {
        set_text(&mut doc, c, "DESCRIPTION", &fields.description);
    }
    if b.free != fields.free {
        let v = if fields.free { "TRANSPARENT" } else { "OPAQUE" };
        doc.set_or_add(c, "TRANSP", v);
    }
    // Times.
    let start_changed = b.all_day != fields.all_day
        || b.start_date != fields.start_date
        || b.start_time != fields.start_time
        || b.start_zone != fields.start_zone;
    let end_changed = start_changed
        || b.end_date != fields.end_date
        || b.end_time != fields.end_time
        || b.end_zone != fields.end_zone;
    // Only a change of the times needs them to read (an event made
    // elsewhere outside the years, or without an end, keeps them as they
    // are when other fields change).
    let span = if start_changed || end_changed {
        span_of(fields).ok_or(NotEditable::Unreadable)?
    } else {
        Span {
            start_local: read.start.local,
            end_local: read.start.local,
            start_instant: read.start.local,
            end_instant: read.start.local,
        }
    };
    let start_form = new_form(
        fields.all_day,
        fields.start_zone.as_deref(),
        read.start_form
            .as_ref()
            .map(|f| (f, b.start_zone.as_deref())),
    );
    let end_form = new_form(
        fields.all_day,
        fields.end_zone.as_deref(),
        read.end_form.as_ref().map(|f| (f, b.end_zone.as_deref())),
    );
    let year = date_text(span.start_local.div_euclid(DAY))
        .get(..4)
        .and_then(|y| y.parse().ok())
        .unwrap_or(2026);
    if start_changed {
        let i = doc.first(c, "DTSTART").ok_or(NotEditable::Unreadable)?;
        let keep_head = matches!(
            (&start_form, &read.start_form),
            (Form::Zoned(a), Some(Form::Zoned(b))) if a == b
        );
        let line = if keep_head {
            doc.with_value(i, &ical_local(span.start_local))
                .ok_or(NotEditable::Unreadable)?
        } else {
            start_form.write("DTSTART", span.start_local)
        };
        doc.set(i, Edit::Replace(line));
        // A series moved: its exceptions move with it.
        if stored.scope == EditScope::Series {
            let delta = span.start_local - read.start.local;
            let day_delta = span.start_local.div_euclid(DAY) - read.start.local.div_euclid(DAY);
            move_exceptions(
                &mut doc,
                &zones,
                c,
                &read.start,
                &start_form,
                (delta, day_delta),
            );
            // A rule made elsewhere: its end moves with it, in the form the
            // new start needs (RFC 5545: a DATE for an all-day start).
            if b.repeat == Repeat::Kept && fields.repeat == Repeat::Kept {
                for i in doc.props(c, "RRULE") {
                    let value = doc
                        .prop(i)
                        .map(|p| p.value.clone())
                        .ok_or(NotEditable::Unreadable)?;
                    if !rule_parts(&value).iter().any(|(k, _)| k == "UNTIL") {
                        continue;
                    }
                    let moved = moved_until(
                        &value,
                        &read.start,
                        &start_form,
                        fields.start_zone.as_deref(),
                        day_delta,
                    )
                    .ok_or(NotEditable::RuleUnsupported)?;
                    let line = doc.with_value(i, &moved).ok_or(NotEditable::Unreadable)?;
                    doc.set(i, Edit::Replace(line));
                }
            }
        }
    }
    if end_changed {
        let end_line = end_form.write("DTEND", span.end_local);
        let keep_head = matches!(
            (&end_form, &read.end_form),
            (Form::Zoned(a), Some(Form::Zoned(b))) if a == b
        );
        for i in doc.props(c, "DURATION") {
            doc.set(i, Edit::Remove);
        }
        if let Some(i) = doc.first(c, "DTEND") {
            let line = if keep_head {
                doc.with_value(i, &ical_local(span.end_local))
                    .unwrap_or(end_line)
            } else {
                end_line
            };
            doc.set(i, Edit::Replace(line));
        } else if let Some(s) = doc.first(c, "DTSTART") {
            doc.insert_after(s, Written::Line(end_line));
        }
    }
    if start_changed || end_changed {
        add_zones(&mut doc, &[&start_form, &end_form], year);
    }
    // The rule (the series only; checked unchanged for an occurrence). A
    // changed day never gets one (`repeat` is locked; refused here too).
    let rule_changed =
        b.repeat != fields.repeat || (start_changed && matches!(fields.repeat, Repeat::Rule(_)));
    if rule_changed && t.rid.is_some() {
        return Err(NotEditable::NotAnOccurrence);
    }
    if rule_changed {
        match &fields.repeat {
            Repeat::None => {
                for i in doc.props(c, "RRULE") {
                    doc.set(i, Edit::Remove);
                }
            }
            Repeat::Kept => {}
            Repeat::Rule(rule) => {
                let line = format!("RRULE:{}", rule_value(rule, fields, &start_form));
                if let [i, rest @ ..] = doc.props(c, "RRULE").as_slice() {
                    doc.set(*i, Edit::Replace(line));
                    for r in rest {
                        doc.set(*r, Edit::Remove);
                    }
                } else {
                    let at = doc
                        .first(c, "DTEND")
                        .or_else(|| doc.first(c, "DTSTART"))
                        .ok_or(NotEditable::Unreadable)?;
                    doc.insert_after(at, Written::Line(line));
                }
            }
        }
    }
    // The people invited: the calendar server sends the invitations,
    // updates and cancellations from this (RFC 6638). The whole series'
    // events get the change (each changed day keeps its own list), one day
    // only its own; a list not changed in the editor loses no line.
    let significant = start_changed || end_changed || rule_changed || b.location != fields.location;
    let list_changed = b.attendees != fields.attendees;
    let ask_again = !b.attendees.is_empty() && (start_changed || end_changed || rule_changed);
    let targets: Vec<usize> = if t.rid.is_none() {
        doc.events()
            .into_iter()
            .filter(|e| {
                doc.first(*e, "UID")
                    .and_then(|i| doc.prop(i))
                    .map(|p| p.value.trim().to_owned())
                    == t.uid
            })
            .collect()
    } else {
        vec![c]
    };
    if list_changed || ask_again {
        for &x in &targets {
            write_attendees(
                &mut doc,
                x,
                (&b.attendees, &fields.attendees),
                (list_changed, ask_again),
                own,
            );
            if x != c {
                stamp(&mut doc, x, now, significant);
            }
        }
    }
    // The stamps, before a new reminder so they stay with the properties.
    stamp(&mut doc, c, now, significant);
    // The reminder.
    if b.reminder != fields.reminder {
        let alarms = doc.children(c, "VALARM");
        match (alarms.first(), fields.reminder) {
            (Some(&a), None) => doc.remove_comp(a),
            (Some(&a), Some(before)) => {
                let i = doc.first(a, "TRIGGER").ok_or(NotEditable::Unreadable)?;
                let line = doc
                    .with_value(i, &trigger(before))
                    .ok_or(NotEditable::Unreadable)?;
                doc.set(i, Edit::Replace(line));
            }
            (None, Some(before)) => {
                let end = doc
                    .comps
                    .get(c)
                    .map(|x| x.end)
                    .ok_or(NotEditable::Unreadable)?;
                for l in alarm_lines(before) {
                    doc.insert_before(end, Written::Line(l));
                }
            }
            (None, None) => {}
        }
    }
    Ok(Applied::Changed(doc.render()))
}

/// The item `raw` with the occurrence at frame time `occurrence` of the
/// series of the event with key `key` left out (`EXDATE` added to the
/// series, in its form; that occurrence's changed copy removed). `key` may
/// be the series' (then `occurrence` is given) or a changed occurrence's.
///
/// # Errors
///
/// Why it cannot be done.
pub fn remove_occurrence(
    raw: &[u8],
    key: &str,
    occurrence: Option<i64>,
    now: i64,
    own: &str,
) -> Result<Vec<u8>, NotEditable> {
    leave_out_day(raw, key, occurrence, Some((now, own)))
}

/// The account's copy `raw` of someone else's repeating meeting with the
/// day at frame time `occurrence` of the series with key `series_key` left
/// out (an `EXDATE` added; that day's changed copy removed), because its
/// organizer cancelled that day (Meetings D2). Unlike
/// [`remove_occurrence`] nothing else changes: no `SEQUENCE`, `DTSTAMP` or
/// `LAST-MODIFIED`, so the organizer's later versions still read as newer.
///
/// # Errors
///
/// Why it cannot be done.
pub fn remove_cancelled_day(
    raw: &[u8],
    series_key: &str,
    occurrence: i64,
) -> Result<Vec<u8>, NotEditable> {
    leave_out_day(raw, series_key, Some(occurrence), None)
}

/// [`remove_occurrence`] (`own_change`: the account's own change, checked
/// and stamped as one) or [`remove_cancelled_day`] (`None`).
fn leave_out_day(
    raw: &[u8],
    key: &str,
    occurrence: Option<i64>,
    own_change: Option<(i64, &str)>,
) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let master = match (t.rid, t.master) {
        (Some(_), Some(m)) => m,
        (None, _) if occurrence.is_some() => t.comp,
        _ => return Err(NotEditable::NotAnOccurrence),
    };
    if let Some((_, own)) = own_change {
        let master_comp = doc.component(master);
        if let Some(why) = refused(&master_comp, own) {
            return Err(why);
        }
        if let Some(why) = refused(&doc.component(t.comp), own) {
            return Err(why);
        }
    }
    let (form, start) = master_form(&doc, &zones, master)?;
    let frame = |m: &Moment| to_frame(m, start.kind, start.zone.as_ref(), start.tz.as_ref());
    let key_time = match (t.rid, occurrence) {
        (Some(i), _) => {
            let m = doc
                .prop(i)
                .and_then(|p| moment(p, &zones))
                .ok_or(NotEditable::Unreadable)?;
            frame(&m)
        }
        (None, Some(o)) => o,
        (None, None) => return Err(NotEditable::NotAnOccurrence),
    };
    for o in overrides_of(&doc, master) {
        let same = doc
            .first(o, "RECURRENCE-ID")
            .and_then(|i| doc.prop(i))
            .and_then(|p| moment(p, &zones))
            .is_some_and(|m| frame(&m) == key_time);
        if same {
            doc.remove_comp(o);
        }
    }
    let line = form.write_list("EXDATE", &[key_time]);
    let at = doc
        .props(master, "EXDATE")
        .last()
        .copied()
        .or_else(|| doc.props(master, "RRULE").last().copied())
        .or_else(|| doc.first(master, "DTSTART"))
        .ok_or(NotEditable::Unreadable)?;
    doc.insert_after(at, Written::Line(line));
    // A day removed changes the repeat: significant (RFC 5546 2.1.4).
    if let Some((now, _)) = own_change {
        stamp(&mut doc, master, now, true);
    }
    Ok(doc.render())
}

/// The frame time, in the series with key `series_key` of item `raw`, of
/// the day the `RECURRENCE-ID` of the event with key `day_key` of the
/// invitation item `invite` names (read in the invitation's own zones).
/// `None` when either cannot be read, `series_key` is not a series' own
/// event, or the day names no `RECURRENCE-ID`.
pub fn day_in_series(raw: &[u8], series_key: &str, invite: &[u8], day_key: &str) -> Option<i64> {
    let doc = Doc::parse(raw).ok()?;
    let t = find_target(&doc, series_key).ok()?;
    if t.rid.is_some() {
        return None;
    }
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let (_, start) = master_form(&doc, &zones, t.comp).ok()?;
    let idoc = Doc::parse(invite).ok()?;
    let it = find_target(&idoc, day_key).ok()?;
    let rid = it.rid.and_then(|i| idoc.prop(i))?;
    let izones_owned = vtimezones(&idoc);
    let izones = Zones::new(izones_owned.iter().collect());
    let m = moment(rid, &izones)?;
    Some(to_frame(
        &m,
        start.kind,
        start.zone.as_ref(),
        start.tz.as_ref(),
    ))
}

/// The key of the changed occurrence of the series with key `series_key`
/// of item `raw` at frame time `occurrence`, when the item has one (its
/// `RECURRENCE-ID` may be written in another form than an invitation's).
pub fn override_at(raw: &[u8], series_key: &str, occurrence: i64) -> Option<String> {
    let doc = Doc::parse(raw).ok()?;
    let t = find_target(&doc, series_key).ok()?;
    if t.rid.is_some() {
        return None;
    }
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let (_, start) = master_form(&doc, &zones, t.comp).ok()?;
    overrides_of(&doc, t.comp).into_iter().find_map(|c| {
        let rid = doc.first(c, "RECURRENCE-ID").and_then(|i| doc.prop(i))?;
        let m = moment(rid, &zones)?;
        (to_frame(&m, start.kind, start.zone.as_ref(), start.tz.as_ref()) == occurrence)
            .then(|| event_key(t.uid.as_deref(), Some(rid)))
    })
}

/// The lines of component `c` of `doc` (its own lines only, or with
/// `children` also those of the components inside it), unfolded, as
/// written lines.
fn comp_lines(doc: &Doc<'_>, c: usize, children: bool) -> Vec<Written> {
    comp_lines_without(doc, c, children, &[])
}

/// [`comp_lines`] without the properties named `skip`.
fn comp_lines_without(doc: &Doc<'_>, c: usize, children: bool, skip: &[&str]) -> Vec<Written> {
    let Some(comp) = doc.comps.get(c) else {
        return Vec::new();
    };
    (comp.begin..=comp.end)
        .filter(|i| {
            doc.lines.get(*i).is_some_and(|l| {
                l.edit != Edit::Remove
                    && (children || matches!(l.role, Role::Begin(x) | Role::End(x) | Role::Prop(x) if x == c))
            })
        })
        .filter_map(|i| doc.prop(i))
        .filter(|p| !skip.iter().any(|s| p.name.eq_ignore_ascii_case(s)))
        .map(|p| Written::Line(property_line(p)))
        .collect()
}

/// Whether the `RECURRENCE-ID` of the event with key `day_key` of the
/// invitation `invite` has a `RANGE` (`THISANDFUTURE`: that day and every
/// later one, RFC 5545 3.8.4.4), or its event has more than one
/// `RECURRENCE-ID`: WeMailIt changes one day only, never such a range.
pub fn day_has_range(invite: &[u8], day_key: &str) -> bool {
    let Ok(doc) = Doc::parse(invite) else {
        return false;
    };
    let Ok(t) = find_target(&doc, day_key) else {
        return false;
    };
    doc.props(t.comp, "RECURRENCE-ID").len() > 1
        || t.rid
            .and_then(|i| doc.prop(i))
            .is_some_and(|p| p.param("RANGE").is_some())
}

/// The account's copy `raw` of someone else's repeating meeting with the
/// day at frame time `occurrence` of the series with key `series_key`
/// replaced by the organizer's version of that day (Meetings D2): the event
/// with key `day_key` of the invitation item `invite` (already cleaned: no
/// `VALARM`, no `METHOD`), with the account's answer `answer` when that day
/// names the account (it is never added to a day it was left out of) and
/// `SCHEDULE-AGENT=CLIENT` on its organizer (WeMailIt answers for this
/// copy, so the calendar server never also does). Only that day: a
/// `RECURRENCE-ID` with a `RANGE` is refused, and repeat lines in the day
/// (`RRULE`, `RDATE`, `EXDATE`, `EXRULE`) are left out. The copy's own
/// reminders for that day (its changed copy's, else the series') go with
/// it; the invitation's `VTIMEZONE`s the copy lacks are added, each name
/// once (a name WeMailIt knows as WeMailIt's own definition, recheck N7);
/// the copy's own zone of a name both have is kept, and the day must
/// then still read as the same day (else refused). Nothing else of the copy
/// changes: no stamps, no other day.
///
/// # Errors
///
/// Why it cannot be done.
pub fn with_invited_day(
    raw: &[u8],
    series_key: &str,
    occurrence: i64,
    invite: &[u8],
    day_key: &str,
    own: &str,
    answer: &str,
) -> Result<Vec<u8>, NotEditable> {
    if day_has_range(invite, day_key) {
        return Err(NotEditable::NotAnOccurrence);
    }
    let answered = super::itip::with_answer_of(invite, own, answer, true, false)?;
    let idoc = Doc::parse(&answered)?;
    let it = find_target(&idoc, day_key)?;
    if it.rid.is_none() {
        return Err(NotEditable::NotAnOccurrence);
    }
    let mut day = comp_lines_without(
        &idoc,
        it.comp,
        false,
        &["RRULE", "RDATE", "EXDATE", "EXRULE"],
    );
    let mut doc = Doc::parse(raw)?;
    let t = find_target(&doc, series_key)?;
    if t.rid.is_some() || t.uid.is_none() || t.uid != it.uid {
        return Err(NotEditable::NotAnOccurrence);
    }
    let zones_owned = vtimezones(&doc);
    let zones = Zones::new(zones_owned.iter().collect());
    let (_, start) = master_form(&doc, &zones, t.comp)?;
    let old = overrides_of(&doc, t.comp).into_iter().find(|c| {
        doc.first(*c, "RECURRENCE-ID")
            .and_then(|i| doc.prop(i))
            .and_then(|p| moment(p, &zones))
            .is_some_and(|m| {
                to_frame(&m, start.kind, start.zone.as_ref(), start.tz.as_ref()) == occurrence
            })
    });
    // The person's reminders for that day, as written in the copy.
    let mut alarms: Vec<u8> = Vec::new();
    for a in doc.children(old.unwrap_or(t.comp), "VALARM") {
        if let Some(x) = doc.comps.get(a) {
            for i in x.begin..=x.end {
                alarms.extend(doc.line_bytes(i));
            }
        }
    }
    if let Some(c) = old {
        doc.remove_comp(c);
    }
    // The day's lines, its reminders before its END.
    let end = day.pop().ok_or(NotEditable::Unreadable)?;
    if !alarms.is_empty() {
        day.push(Written::Raw(alarms));
    }
    day.push(end);
    let cal_end = doc
        .comps
        .first()
        .map(|c| c.end)
        .ok_or(NotEditable::Unreadable)?;
    for w in day {
        doc.insert_before(cal_end, w);
    }
    let (year, _, _) = super::time::civil_from_days(occurrence.div_euclid(DAY));
    add_day_zones(&mut doc, &idoc, year)?;
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    super::event::index_rows(&out).map_err(|_| NotEditable::Unreadable)?;
    // The day as written must read as the day the card showed: a zone name
    // the copy already has keeps the copy's definition (review L4).
    if override_at(&out, series_key, occurrence).is_none() {
        return Err(NotEditable::Unreadable);
    }
    Ok(out)
}

/// The zones of the invitation item `idoc` that the copy `doc` does not
/// have, added before its first event (each name once, at most 50).
fn add_day_zones(doc: &mut Doc<'_>, idoc: &Doc<'_>, year: i32) -> Result<(), NotEditable> {
    let tzid = |d: &Doc<'_>, c: usize| {
        d.first(c, "TZID")
            .and_then(|i| d.prop(i))
            .map(|p| p.value.trim().to_owned())
    };
    let mut have: Vec<String> = doc
        .children(0, "VTIMEZONE")
        .into_iter()
        .filter_map(|c| tzid(doc, c))
        .collect();
    let first_event = doc
        .events()
        .first()
        .and_then(|c| doc.comps.get(*c))
        .map(|c| c.begin)
        .ok_or(NotEditable::Unreadable)?;
    for z in idoc.children(0, "VTIMEZONE").into_iter().take(50) {
        let Some(name) = tzid(idoc, z) else {
            continue;
        };
        if have.contains(&name) {
            continue;
        }
        // A zone WeMailIt knows by name gets WeMailIt's own definition,
        // never the invitation's (recheck N7): the calendar server then
        // reads the day as WeMailIt does.
        let own_zone = super::tz::resolve(&name, &[])
            .and_then(|s| s.iana().map(str::to_owned))
            .and_then(|iana| vtimezone(&iana, year));
        if let Some(lines) = own_zone {
            for l in lines {
                let l = if l.starts_with("TZID:") {
                    format!("TZID:{name}")
                } else {
                    l
                };
                doc.insert_before(first_event, Written::Line(l));
            }
        } else {
            for w in comp_lines(idoc, z, true) {
                doc.insert_before(first_event, w);
            }
        }
        have.push(name);
    }
    Ok(())
}

/// The changed occurrence with key `key` of item `raw` as an event of its
/// own (for Recently Deleted, before that day is deleted): a new item with
/// the item's `VTIMEZONE`s and that `VEVENT` (its reminders included),
/// named `uid`, without `RECURRENCE-ID` or any rule, `DTSTAMP` `now`.
/// Restoring it puts that day back as an event of its own, with its own
/// time, place and notes.
///
/// # Errors
///
/// Why it cannot be done (not a changed occurrence, unreadable).
pub fn detached_occurrence(
    raw: &[u8],
    key: &str,
    uid: &str,
    now: i64,
) -> Result<Vec<u8>, NotEditable> {
    let doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    if t.rid.is_none() {
        return Err(NotEditable::NotAnOccurrence);
    }
    let eol = doc.eol;
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    for line in [
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        format!("PRODID:{PRODID}"),
        "CALSCALE:GREGORIAN".to_owned(),
    ] {
        out.extend_from_slice(fold(&line, eol).as_bytes());
    }
    let uid_line = fold(&format!("UID:{}", escape(uid)), eol);
    let stamp_line = fold(&format!("DTSTAMP:{}", crate::dav::xml::ical_utc(now)), eol);
    // RFC 5545 needs both in an event of its own: written where the
    // changed day had them, else right after its `BEGIN`.
    let has_uid = doc.first(t.comp, "UID").is_some();
    let has_stamp = doc.first(t.comp, "DTSTAMP").is_some();
    let copy = |comp: usize, out: &mut Vec<u8>| -> Result<(), NotEditable> {
        let c = doc.comps.get(comp).ok_or(NotEditable::Unreadable)?;
        for i in c.begin..=c.end {
            let own_prop =
                comp == t.comp && doc.lines.get(i).is_some_and(|l| l.role == Role::Prop(comp));
            let name = doc.prop(i).map_or("", |p| p.name.as_str());
            match (own_prop, name) {
                (true, "RECURRENCE-ID" | "RRULE" | "RDATE" | "EXDATE" | "EXRULE") => {}
                (true, "UID") => {
                    out.extend_from_slice(uid_line.as_bytes());
                    if !has_stamp {
                        out.extend_from_slice(stamp_line.as_bytes());
                    }
                }
                (true, "DTSTAMP") => out.extend_from_slice(stamp_line.as_bytes()),
                _ => {
                    out.extend_from_slice(&doc.line_bytes(i));
                    if comp == t.comp && i == c.begin && !has_uid {
                        out.extend_from_slice(uid_line.as_bytes());
                        if !has_stamp {
                            out.extend_from_slice(stamp_line.as_bytes());
                        }
                    }
                }
            }
        }
        Ok(())
    };
    for z in doc.children(0, "VTIMEZONE").into_iter().take(50) {
        copy(z, &mut out)?;
    }
    copy(t.comp, &mut out)?;
    out.extend_from_slice(fold("END:VCALENDAR", eol).as_bytes());
    Ok(out)
}

/// Whether the whole item `raw` may be deleted for the event with key
/// `key`: one `UID` in it. Meetings (organized here or elsewhere) and
/// cancelled events are deleted whole (Calendar round three); who is told
/// is the caller's choice ([`Meeting`]).
///
/// # Errors
///
/// Why not.
pub fn deletable(raw: &[u8], key: &str) -> Result<(), NotEditable> {
    let doc = Doc::parse(raw)?;
    let t = find_target(&doc, key)?;
    let uid = t.uid.clone();
    for c in doc.events() {
        let comp = doc.component(c);
        if comp.first("UID").map(|p| p.value.trim().to_owned()) != uid {
            return Err(NotEditable::Unreadable);
        }
    }
    Ok(())
}

/// What an event is to the account, for deleting and answering.
#[allow(clippy::struct_excessive_bools)] // one flag per fact of the item
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Meeting {
    /// The account organizes it and has invited people.
    pub organizer: bool,
    /// Someone else organizes it and invited the account.
    pub invited: bool,
    /// Cancelled by its organizer.
    pub cancelled: bool,
    /// How many people are invited (the account left out).
    pub attendees: usize,
    /// The organizer's address (`invited`).
    pub organizer_address: Option<String>,
    /// The account's answer (`invited`), upper case (`ACCEPTED` …).
    pub answer: Option<String>,
    /// WeMailIt sends the answers (`SCHEDULE-AGENT=CLIENT` on the organizer).
    pub client_replies: bool,
}

/// What the event with key `key` of `raw` is to `own` (`None` when it
/// cannot be read).
pub fn meeting_of(raw: &[u8], key: &str, own: &str) -> Option<Meeting> {
    let doc = Doc::parse(raw).ok()?;
    let t = find_target(&doc, key).ok()?;
    let comp = doc.component(t.master.unwrap_or(t.comp));
    let own_comp = doc.component(t.comp);
    let organizer = comp.first("ORGANIZER");
    let attendees = comp.all("ATTENDEE").filter(|p| !is_own(p, own)).count();
    let mine = own_comp.all("ATTENDEE").find(|p| is_own(p, own));
    let cancelled = own_comp
        .first("STATUS")
        .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED"));
    let invited = organizer.is_some_and(|o| !is_own(o, own));
    Some(Meeting {
        organizer: organizer.is_none_or(|o| is_own(o, own)) && attendees > 0,
        invited,
        cancelled,
        attendees,
        organizer_address: organizer
            .filter(|_| invited)
            .map(|o| clean_line(&address(o), 254)),
        answer: mine.map(|p| {
            p.param("PARTSTAT")
                .unwrap_or("NEEDS-ACTION")
                .trim()
                .to_ascii_uppercase()
        }),
        client_replies: organizer.is_some_and(|o| {
            o.param("SCHEDULE-AGENT")
                .is_some_and(|a| a.trim().eq_ignore_ascii_case("CLIENT"))
        }),
    })
}

/// Whether the event an answer to the event with key `key` of `raw` is
/// about (its series' main event, else itself) names `own` (recheck N4: the
/// answer goes for the whole item, so the gate reads the main event, not
/// the day clicked).
pub fn main_names(raw: &[u8], key: &str, own: &str) -> bool {
    let Ok(doc) = Doc::parse(raw) else {
        return false;
    };
    let Ok(t) = find_target(&doc, key) else {
        return false;
    };
    doc.component(t.master.unwrap_or(t.comp))
        .all("ATTENDEE")
        .any(|p| is_own(p, own))
}

/// Whether any event of `raw` names an organizer (true when it cannot be
/// read: never taken for the person's own event then).
pub fn has_organizer(raw: &[u8]) -> bool {
    let Ok(doc) = Doc::parse(raw) else {
        return true;
    };
    doc.events()
        .into_iter()
        .any(|c| doc.first(c, "ORGANIZER").is_some())
}

/// Whether every event of `raw` names one organizer, on one line (review
/// L7, also for a copy in the calendar: a copy made before the check or by
/// another program).
pub fn one_organizer(raw: &[u8]) -> bool {
    let Ok(doc) = Doc::parse(raw) else {
        return false;
    };
    let mut seen: Option<String> = None;
    for c in doc.events() {
        let comp = doc.component(c);
        let mut lines = comp.all("ORGANIZER");
        let first = lines.next().map(|p| address(p).to_lowercase());
        if lines.next().is_some() {
            return false;
        }
        if let Some(a) = first {
            if seen.as_ref().is_some_and(|s| *s != a) {
                return false;
            }
            seen = Some(a);
        }
    }
    true
}

/// The property naming the invitation an own copy was added from (Add To My
/// Calendar Only, Meetings D3): that invitation's `UID`.
pub const ADDED_FROM: &str = "X-WEMAILIT-ADDED-FROM";

/// Item `raw` with every event marked as added from the invitation with
/// `UID` `source_uid` ([`ADDED_FROM`]).
///
/// # Errors
///
/// Why it cannot be written.
pub fn mark_added_from(raw: &[u8], source_uid: &str) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let value = escape(&clean_line(source_uid, 1024));
    for c in doc.events() {
        doc.set_or_add(c, ADDED_FROM, &value);
    }
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    Ok(out)
}

/// What the whole item `raw` is to the account with the addresses `own`
/// (any of them is the account), for Recently Deleted and Put Back: the
/// main event's facts ([`meeting_of`]), but the people counted over every
/// event of the item (the series and its changed days), each address once,
/// and the account's meeting when every organizer named is one of `own`
/// (review L2: people only on a changed day, or an organizer under another
/// of the account's addresses, are still the account's meeting). `None`
/// when it cannot be read.
pub fn item_meeting(raw: &[u8], own: &[String]) -> Option<Meeting> {
    let own: Vec<&str> = own
        .iter()
        .map(|o| o.trim())
        .filter(|o| !o.is_empty())
        .collect();
    let mine = |p: &Property| own.iter().any(|o| is_own(p, o));
    let doc = Doc::parse(raw).ok()?;
    let events = doc.events();
    let main = events
        .iter()
        .copied()
        .find(|c| doc.first(*c, "RECURRENCE-ID").is_none())
        .or_else(|| events.first().copied())?;
    let comp = doc.component(main);
    let mut people: Vec<String> = Vec::new();
    let mut organized_here = true;
    for c in &events {
        let e = doc.component(*c);
        for o in e.all("ORGANIZER") {
            if !mine(o) {
                organized_here = false;
            }
        }
        for p in e.all("ATTENDEE") {
            let a = address(p).to_lowercase();
            if !mine(p) && !a.is_empty() && !people.contains(&a) && people.len() < 10_000 {
                people.push(a);
            }
        }
    }
    let organizer = comp.first("ORGANIZER");
    let invited = organizer.is_some_and(|o| !mine(o));
    let cancelled = comp
        .first("STATUS")
        .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED"));
    let answer = comp.all("ATTENDEE").find(|p| mine(p)).map(|p| {
        p.param("PARTSTAT")
            .unwrap_or("NEEDS-ACTION")
            .trim()
            .to_ascii_uppercase()
    });
    Some(Meeting {
        organizer: organized_here && !invited && !people.is_empty(),
        invited,
        cancelled,
        attendees: people.len(),
        organizer_address: organizer
            .filter(|_| invited)
            .map(|o| clean_line(&address(o), 254)),
        answer,
        client_replies: organizer.is_some_and(|o| {
            o.param("SCHEDULE-AGENT")
                .is_some_and(|a| a.trim().eq_ignore_ascii_case("CLIENT"))
        }),
    })
}

/// A parameter value as written: quoted when it holds `:`, `;` or `,`
/// (it never holds a quote or a control character: those were read away).
fn param_value(v: &str) -> String {
    let v: String = v.chars().filter(|c| *c != '"' && !c.is_control()).collect();
    if v.contains([':', ';', ',']) {
        format!("\"{v}\"")
    } else {
        v
    }
}

/// The content line of `p` (its value as it is, not escaped again).
pub(super) fn property_line(p: &Property) -> String {
    let mut out = p.name.clone();
    for param in &p.params {
        out.push(';');
        out.push_str(&param.name);
        out.push('=');
        out.push_str(
            &param
                .values
                .iter()
                .map(|v| param_value(v))
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    out.push(':');
    out.push_str(&p.value);
    out
}

/// `p` with the parameters `set` set (added or replaced) and `drop`
/// removed; every other parameter kept.
pub(super) fn with_params(p: &Property, set: &[(&str, &str)], drop: &[&str]) -> Property {
    let mut out = p.clone();
    out.params
        .retain(|x| !drop.contains(&x.name.as_str()) && !set.iter().any(|(n, _)| *n == x.name));
    for (n, v) in set {
        out.params.push(ical::Param {
            name: (*n).to_owned(),
            values: vec![(*v).to_owned()],
        });
    }
    out
}

/// The `ORGANIZER` line of a meeting the account organizes.
fn organizer_line(own: &str) -> String {
    format!("ORGANIZER:mailto:{}", own.trim())
}

/// The `ATTENDEE` line of a person newly invited.
fn attendee_line(address: &str) -> String {
    format!("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{address}")
}

/// Writes the change of the attendees from `old` to `new` into event `c`
/// (the account's own line, if listed, untouched). Only when the list was
/// `changed` in the editor: the people the person removed lose their line
/// (no other line is ever removed: one beyond what the editor shows, or one
/// it shows cleaned, stays), and the people added get one when `c` has none
/// for them. When the times changed (`ask_again`) everyone kept is asked
/// again (`PARTSTAT=NEEDS-ACTION;RSVP=TRUE`, RFC 5546 3.2.2): every line, when
/// the list itself was not changed. The account becomes the `ORGANIZER`
/// when there is none.
fn write_attendees(
    doc: &mut Doc<'_>,
    c: usize,
    (old, new): (&[String], &[String]),
    (changed, ask_again): (bool, bool),
    own: &str,
) {
    let has = |list: &[String], a: &str| list.iter().any(|x| x.eq_ignore_ascii_case(a));
    let mut present: Vec<String> = Vec::new();
    for i in doc.props(c, "ATTENDEE") {
        let Some(p) = doc.prop(i).cloned() else {
            continue;
        };
        if is_own(&p, own) {
            continue;
        }
        let a = address(&p);
        if changed && has(old, &a) && !has(new, &a) {
            doc.set(i, Edit::Remove);
            continue;
        }
        present.push(a.clone());
        if ask_again && (!changed || has(old, &a)) {
            let line = property_line(&with_params(
                &p,
                &[("PARTSTAT", "NEEDS-ACTION"), ("RSVP", "TRUE")],
                &[],
            ));
            doc.set(i, Edit::Replace(line));
        }
    }
    if !changed {
        return;
    }
    let added: Vec<&String> = new
        .iter()
        .filter(|a| !has(old, a) && !has(&present, a))
        .collect();
    if doc.first(c, "ORGANIZER").is_none() && !new.is_empty() {
        if let Some(at) = doc.property_slot(c) {
            doc.insert_before(at, Written::Line(organizer_line(own)));
        }
    }
    if let Some(at) = doc.property_slot(c) {
        for a in added {
            doc.insert_before(at, Written::Line(attendee_line(a)));
        }
    }
}

/// The editor fields whose change sends the attendees an update (or, for
/// `attendees`, invitations and cancellations to the people added and
/// removed): what saving a meeting with `attendees` already invited tells
/// people about.
pub const UPDATE_FIELDS: &[&str] = &[
    "allDay",
    "startDate",
    "startTime",
    "endDate",
    "endTime",
    "startZone",
    "endZone",
    "repeat",
    "location",
    "attendees",
];

/// Whether the change from `b` to `f` is significant (RFC 5546 2.1.4: the
/// times, the repeat, the place): `SEQUENCE` goes up and everyone invited
/// is sent the update.
pub fn sends_updates(b: &EventFields, f: &EventFields) -> bool {
    !same_times(b, f) || b.repeat != f.repeat || b.location != f.location
}

/// How many people the calendar server may tell when the event `b` (with
/// `everyone` people invited in all, the account left out) is saved as `f`:
/// everyone invited before (each may get an update, or a cancellation when
/// removed) and the people added. Counted so for any change of a meeting,
/// significant or not: whether SOGo also sends for a change that does not
/// raise `SEQUENCE` is not known (`docs/development.md`, "Needs A Real SOGo
/// Test"), and the sending limits must not count less than may be sent.
pub fn people_told(b: &EventFields, f: &EventFields, everyone: usize) -> u32 {
    let has = |list: &[String], a: &str| list.iter().any(|x| x.eq_ignore_ascii_case(a));
    let added = f.attendees.iter().filter(|a| !has(&b.attendees, a)).count();
    u32::try_from(everyone.saturating_add(added)).unwrap_or(u32::MAX)
}

/// A new item (`VCALENDAR` 2.0) of one event with `uid` and `fields`
/// (normalized and checked), made at `now`; with attendees, `own` (the
/// account) is its `ORGANIZER` and the calendar server sends the
/// invitations (RFC 6638).
pub fn new_event(uid: &str, fields: &EventFields, now: i64, own: &str) -> Vec<u8> {
    let eol = "\r\n";
    let utc = crate::dav::xml::ical_utc(now);
    let span = span_of(fields);
    let (sl, el) = span
        .as_ref()
        .map_or((0, DAY), |s| (s.start_local, s.end_local));
    let start_form = new_form(fields.all_day, fields.start_zone.as_deref(), None);
    let end_form = new_form(fields.all_day, fields.end_zone.as_deref(), None);
    let year = date_text(sl.div_euclid(DAY))
        .get(..4)
        .and_then(|y| y.parse().ok())
        .unwrap_or(2026);
    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        format!("PRODID:{PRODID}"),
        "CALSCALE:GREGORIAN".to_owned(),
    ];
    let mut zones: Vec<&str> = Vec::new();
    for f in [&start_form, &end_form] {
        if let Form::Zoned(z) = f {
            if !zones.contains(&z.as_str()) {
                zones.push(z);
                lines.extend(vtimezone(z, year).unwrap_or_default());
            }
        }
    }
    lines.extend([
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{}", escape(uid)),
        format!("DTSTAMP:{utc}"),
        format!("CREATED:{utc}"),
        format!("LAST-MODIFIED:{utc}"),
        "SEQUENCE:0".to_owned(),
        format!("SUMMARY:{}", escape(&fields.summary)),
        start_form.write("DTSTART", sl),
        end_form.write("DTEND", el),
    ]);
    if let Repeat::Rule(rule) = &fields.repeat {
        lines.push(format!("RRULE:{}", rule_value(rule, fields, &start_form)));
    }
    if !fields.location.is_empty() {
        lines.push(format!("LOCATION:{}", escape(&fields.location)));
    }
    if !fields.description.is_empty() {
        lines.push(format!("DESCRIPTION:{}", escape(&fields.description)));
    }
    lines.push(format!(
        "TRANSP:{}",
        if fields.free { "TRANSPARENT" } else { "OPAQUE" }
    ));
    if !fields.attendees.is_empty() {
        lines.push(organizer_line(own));
        lines.extend(fields.attendees.iter().map(|a| attendee_line(a)));
    }
    if let Some(before) = fields.reminder {
        lines.extend(alarm_lines(before));
    }
    lines.push("END:VEVENT".to_owned());
    lines.push("END:VCALENDAR".to_owned());
    lines
        .iter()
        .map(|l| fold(l, eol))
        .collect::<String>()
        .into_bytes()
}

/// The key of the item's series or single event (its first `VEVENT`
/// without a `RECURRENCE-ID`).
pub fn main_key(raw: &[u8]) -> Option<String> {
    let doc = Doc::parse(raw).ok()?;
    let c = doc
        .events()
        .into_iter()
        .find(|c| doc.first(*c, "RECURRENCE-ID").is_none())?;
    let uid = doc
        .first(c, "UID")
        .and_then(|i| doc.prop(i))
        .map(|p| p.value.trim().to_owned());
    Some(event_key(uid.as_deref(), None))
}

/// The one-line summary of an item for Recently Deleted: the first event's
/// title, start (instant, all-day as UTC midnight) and first day.
pub(crate) fn summary_of(raw: &[u8]) -> (String, i64, bool, Option<String>) {
    let Ok(cal) = ical::parse(raw) else {
        return (String::new(), 0, false, None);
    };
    let zones = Zones::new(
        cal.children
            .iter()
            .filter(|c| c.name == "VTIMEZONE")
            .take(50)
            .collect(),
    );
    let Some(v) = cal
        .children
        .iter()
        .find(|c| c.name == "VEVENT" && c.first("RECURRENCE-ID").is_none())
        .or_else(|| cal.children.iter().find(|c| c.name == "VEVENT"))
    else {
        return (String::new(), 0, false, None);
    };
    let title = v
        .first("SUMMARY")
        .map_or_default(|p| clean_line(&unescape_text(&p.value), MAX_SUMMARY_CHARS));
    let Some(m) = v.first("DTSTART").and_then(|p| moment(p, &zones)) else {
        return (title, 0, false, None);
    };
    let all_day = m.kind == Kind::Date;
    let day = all_day.then(|| date_text(m.local.div_euclid(DAY)));
    (title, m.instant_or_local(), all_day, day)
}

#[path = "split.rs"]
mod split;
pub use split::{series_start, split_fields, split_series, still_holds, Split};

#[cfg(test)]
#[path = "edit_tests.rs"]
mod tests;
