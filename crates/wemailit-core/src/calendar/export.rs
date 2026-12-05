//! Exporting one calendar as a calendar file (`.ics`,
//! `design/mockups/calendar-export-save-all.html`, views 1 and 2, decisions
//! D1 to D11).
//!
//! - **Which calendars** (D2): the person's own calendars and calendars
//!   shared with them (read only too), exactly as the mail server gave them;
//!   never a subscribed calendar (its site already publishes the file) and
//!   never Recently Deleted (a separate table, never read here).
//! - **Whole or dates** (D3): every event, or only those with a day between
//!   two dates (days in the person's calendar time zone, at most
//!   [`MAX_EXPORT_YEARS`] apart). A repeating event comes whole, with all its
//!   days, when any of its days falls between them: its days are worked out
//!   from the stored index, one occurrence is enough.
//! - **What the file holds** (D4, [`Joiner`]): one `VCALENDAR` with
//!   WeMailIt's `PRODID` and the calendar's name; each stored item's `VEVENT`s
//!   byte for byte as stored (folded lines kept, line ends written as `CRLF`,
//!   a lone carriage return counted as a line end as everywhere in WeMailIt);
//!   each time zone (`VTIMEZONE`) once; WeMailIt's own `X-WEMAILIT-` lines
//!   left out. An item that is not UTF-8 text or cannot be split is left out
//!   and counted (`skipped`); one without an event (a task) is not an event
//!   and is neither exported nor counted.
//! - **Two definitions of one zone name**: the first one met is kept, the
//!   later ones are dropped (the mockup's "What I Could Not Check": each
//!   calendar server writes the same zone from the same rules, so this loses
//!   nothing in practice; a real Mailcow test should confirm it). How many
//!   were dropped is logged, never which.
//! - **Size** (D6): at most [`MAX_EXPORT_BYTES`] of file; more is refused as
//!   too large (choose fewer dates), never cut short.
//! - **The name** (D5): the calendar's name by the app's rule for names
//!   offered for saving ([`crate::file_name::safe_filename`]), with the dates
//!   when chosen, and `.ics` ([`export_file_name`]).
//!
//! Nothing is asked of the mail server and nothing is changed.

use std::collections::HashMap;

use serde::Serialize;

use super::edit::PRODID;

/// Largest file made: 16 MB (D6).
pub const MAX_EXPORT_BYTES: usize = 16 * 1024 * 1024;
/// Furthest apart the two dates of an export may be, in years (D3).
pub const MAX_EXPORT_YEARS: i16 = 10;
/// The name of a file whose calendar name leaves nothing usable.
pub const FALLBACK_EXPORT_NAME: &str = "calendar";
/// Deepest nesting of components read in one item (`VCALENDAR` is 1).
const MAX_DEPTH: usize = 16;
/// The prefix of WeMailIt's own lines, left out of an export (D4).
const OWN_PREFIX: &str = "X-WEMAILIT-";
/// The longest line written by the export itself, in bytes (RFC 5545 3.1).
const FOLD_BYTES: usize = 75;

/// Only the events with a day between two dates (D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportDates {
    /// The first day, `YYYY-MM-DD`.
    pub from: String,
    /// The last day (included), `YYYY-MM-DD`.
    pub to: String,
    /// The IANA zone the days are in (the person's calendar time zone).
    pub time_zone: String,
}

/// A calendar file made from one calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalendarExport {
    /// The file's name, `.ics` included, already safe to offer for saving
    /// ([`export_file_name`]).
    pub file_name: String,
    /// The file (empty when `count` is 0: nothing to export, no file made).
    pub ics: String,
    /// Events in it (a repeating event with its changed days counts once).
    pub count: u32,
    /// Stored events left out: not UTF-8 text, or they cannot be split.
    pub skipped: u32,
}

/// The days of `dates` in zone `viewer` as the instants `[from, to)`:
/// midnight starting the first day to midnight ending the last.
///
/// # Errors
///
/// [`crate::error::Error::InvalidConfig`] for a date that is not
/// `YYYY-MM-DD`, a last day before the first, or days more than
/// [`MAX_EXPORT_YEARS`] apart (field `from` or `to`).
pub(crate) fn window_of(
    dates: &ExportDates,
    viewer: &jiff::tz::TimeZone,
) -> crate::error::Result<(i64, i64)> {
    use crate::error::Error;
    let from = crate::sieve::vacation::parse_day(&dates.from)
        .ok_or_else(|| Error::invalid_config("from", "must be a day, YYYY-MM-DD"))?;
    let to = crate::sieve::vacation::parse_day(&dates.to)
        .ok_or_else(|| Error::invalid_config("to", "must be a day, YYYY-MM-DD"))?;
    if to < from {
        return Err(Error::invalid_config("to", "must not be before from"));
    }
    let furthest = from
        .checked_add(jiff::Span::new().years(MAX_EXPORT_YEARS))
        .map_err(|_| Error::invalid_config("to", "the dates are too far apart"))?;
    if to > furthest {
        return Err(Error::invalid_config("to", "the dates are too far apart"));
    }
    let after = to
        .tomorrow()
        .map_err(|_| Error::invalid_config("to", "must be a day, YYYY-MM-DD"))?;
    let start = from
        .to_zoned(viewer.clone())
        .map_err(|_| Error::invalid_config("from", "must be a day, YYYY-MM-DD"))?
        .timestamp()
        .as_second();
    let end = after
        .to_zoned(viewer.clone())
        .map_err(|_| Error::invalid_config("to", "must be a day, YYYY-MM-DD"))?
        .timestamp()
        .as_second();
    Ok((start, end))
}

/// The file name of an export of the calendar named `name` (D5):
/// `Work.ics`, or `Work 2026-01-01 to 2026-12-31.ics` with dates, made safe
/// by the app's rule for names offered for saving; `calendar.ics` when
/// nothing usable is left. The server, the desktop app and the web client
/// all offer this name.
pub fn export_file_name(name: &str, dates: Option<&ExportDates>) -> String {
    use crate::file_name::{safe_filename, FALLBACK_FILENAME};
    let name = name.trim();
    // Nothing usable in the name (the rule's own fallback): "calendar".
    let usable = safe_filename(Some(name)) != FALLBACK_FILENAME
        || name.eq_ignore_ascii_case(FALLBACK_FILENAME);
    let name = if usable { name } else { FALLBACK_EXPORT_NAME };
    let stem = match dates {
        Some(d) => format!("{name} {} to {}", d.from, d.to),
        None => name.to_owned(),
    };
    let file = safe_filename(Some(&format!("{stem}.ics")));
    // The ending written just above, exactly: kept unless the rule cut it.
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    let kept = file.ends_with(".ics") && file.len() > ".ics".len();
    if kept {
        file
    } else {
        format!("{FALLBACK_EXPORT_NAME}.ics")
    }
}

/// One logical line of an item: its physical lines (the first, then the
/// folded ones, each still starting with its space or tab) and the line
/// unfolded.
struct Logical<'a> {
    physical: Vec<&'a str>,
    text: String,
}

impl Logical<'_> {
    /// The property name, upper case (ASCII).
    fn name(&self) -> String {
        let end = self.text.find([':', ';']).unwrap_or(self.text.len());
        self.text[..end].trim().to_ascii_uppercase()
    }

    /// The value after the first `:` (trimmed).
    fn value(&self) -> &str {
        self.text.split_once(':').map_or("", |(_, v)| v.trim())
    }

    /// Appends the physical lines to `out`, each ended with `CRLF`.
    fn write(&self, out: &mut String) {
        for p in &self.physical {
            out.push_str(p);
            out.push_str("\r\n");
        }
    }
}

/// The physical lines of `text`: `CRLF`, `LF` and a lone `CR` each end one.
fn physical_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                out.push(&text[start..i]);
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            b'\n' => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The logical lines of `text` (blank lines left out).
fn logical_lines(text: &str) -> Vec<Logical<'_>> {
    let mut out: Vec<Logical<'_>> = Vec::new();
    for line in physical_lines(text) {
        if let Some(rest) = line.strip_prefix([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.physical.push(line);
                last.text.push_str(rest);
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        out.push(Logical {
            physical: vec![line],
            text: line.to_owned(),
        });
    }
    out
}

/// A top-level component of a stored item, as it goes into the file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// A `VEVENT` (with what it holds, such as `VALARM`).
    Event(String),
    /// A `VTIMEZONE`: its `TZID`, its text unfolded (to compare two
    /// definitions) and its text as written.
    Zone {
        tzid: String,
        unfolded: String,
        text: String,
    },
}

/// The events and time zones of item `item` (see the module docs), or
/// `None` when it cannot be split: no `VCALENDAR`, `BEGIN` and `END` that do
/// not match, or nesting deeper than [`MAX_DEPTH`].
fn parts_of(item: &str) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut seen_calendar = false;
    // The component being read: its name, its text, its text unfolded and
    // its `TZID`.
    let mut current: Option<(String, String, String, String)> = None;
    for line in logical_lines(item) {
        let name = line.name();
        match name.as_str() {
            "BEGIN" => {
                let value = line.value().to_ascii_uppercase();
                if stack.is_empty() {
                    if value != "VCALENDAR" || seen_calendar {
                        return None;
                    }
                    seen_calendar = true;
                    stack.push(value);
                    continue;
                }
                if stack.len() >= MAX_DEPTH {
                    return None;
                }
                stack.push(value.clone());
                if stack.len() == 2 {
                    current = Some((value, String::new(), String::new(), String::new()));
                }
            }
            "END" => {
                let value = line.value().to_ascii_uppercase();
                if stack.last() != Some(&value) {
                    return None;
                }
                stack.pop();
                if stack.is_empty() {
                    // Everything after the calendar is not read.
                    break;
                }
                if stack.len() == 1 {
                    let (kind, mut text, mut unfolded, tzid) = current.take()?;
                    line.write(&mut text);
                    unfolded.push_str(&line.text);
                    unfolded.push('\n');
                    match kind.as_str() {
                        "VEVENT" => parts.push(Part::Event(text)),
                        "VTIMEZONE" if !tzid.is_empty() => parts.push(Part::Zone {
                            tzid,
                            unfolded,
                            text,
                        }),
                        // Tasks, notes and anything else: not an event.
                        _ => {}
                    }
                    continue;
                }
            }
            _ => {}
        }
        if stack.len() < 2 {
            // The calendar's own lines (VERSION, PRODID, METHOD…): the file
            // has its own.
            continue;
        }
        if name.starts_with(OWN_PREFIX) {
            continue;
        }
        if let Some((_, text, unfolded, tzid)) = current.as_mut() {
            if name == "TZID" && stack.len() == 2 && tzid.is_empty() {
                line.value().clone_into(tzid);
            }
            line.write(text);
            unfolded.push_str(&line.text);
            unfolded.push('\n');
        }
    }
    (seen_calendar && stack.is_empty()).then_some(parts)
}

/// `text` as an iCalendar text value (RFC 5545 3.3.11).
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Appends `line` folded at [`FOLD_BYTES`] (on character boundaries), each
/// physical line ended with `CRLF`.
fn push_folded(out: &mut String, line: &str) {
    let mut width = 0usize;
    for c in line.chars() {
        let len = c.len_utf8();
        if width + len > FOLD_BYTES {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += len;
    }
    out.push_str("\r\n");
}

/// A calendar file being joined from stored items (D4): the header, the
/// time zones once each, the events, the end.
#[derive(Debug)]
pub(crate) struct Joiner {
    header: String,
    zones: String,
    events: String,
    /// The zones written, by `TZID`, with their text unfolded.
    zone_ids: HashMap<String, String>,
    max_bytes: usize,
    count: u32,
    skipped: u32,
    /// Later definitions of a zone name that differ from the first, dropped.
    zone_clashes: u32,
}

/// The end of the file.
const FOOTER: &str = "END:VCALENDAR\r\n";

/// A joined file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Joined {
    /// The file (empty when `count` is 0).
    pub text: String,
    pub count: u32,
    pub skipped: u32,
    pub zone_clashes: u32,
}

impl Joiner {
    /// A file for the calendar named `name`, at most `max_bytes`.
    pub(crate) fn new(name: &str, max_bytes: usize) -> Self {
        let mut header = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
        push_folded(&mut header, &format!("PRODID:{PRODID}"));
        header.push_str("CALSCALE:GREGORIAN\r\n");
        let name = crate::contacts::vcard::clean_line(name, 256);
        if !name.trim().is_empty() {
            push_folded(
                &mut header,
                &format!("X-WR-CALNAME:{}", escape_text(name.trim())),
            );
        }
        Self {
            header,
            zones: String::new(),
            events: String::new(),
            zone_ids: HashMap::new(),
            max_bytes,
            count: 0,
            skipped: 0,
            zone_clashes: 0,
        }
    }

    /// The file's size so far, its end included.
    fn size(&self) -> usize {
        self.header.len() + self.zones.len() + self.events.len() + FOOTER.len()
    }

    /// Adds stored item `raw`; `false` when the file would pass its size
    /// (nothing of the item is added then).
    pub(crate) fn push(&mut self, raw: &[u8]) -> bool {
        let Ok(item) = std::str::from_utf8(raw) else {
            self.skipped = self.skipped.saturating_add(1);
            return true;
        };
        let Some(parts) = parts_of(item) else {
            self.skipped = self.skipped.saturating_add(1);
            return true;
        };
        if !parts.iter().any(|p| matches!(p, Part::Event(_))) {
            return true;
        }
        // What this item adds: its events, and its zones not written yet.
        let mut zones: Vec<(String, String, String)> = Vec::new();
        let mut events = String::new();
        let mut clashes = 0u32;
        for part in parts {
            match part {
                Part::Event(text) => events.push_str(&text),
                Part::Zone {
                    tzid,
                    unfolded,
                    text,
                } => {
                    let known = self
                        .zone_ids
                        .get(&tzid)
                        .or_else(|| zones.iter().find(|z| z.0 == tzid).map(|z| &z.1));
                    match known {
                        Some(first) if *first == unfolded => {}
                        Some(_) => clashes += 1,
                        None => zones.push((tzid, unfolded, text)),
                    }
                }
            }
        }
        let added = events.len() + zones.iter().map(|z| z.2.len()).sum::<usize>();
        if self.size().saturating_add(added) > self.max_bytes {
            return false;
        }
        for (tzid, unfolded, text) in zones {
            self.zones.push_str(&text);
            self.zone_ids.insert(tzid, unfolded);
        }
        self.events.push_str(&events);
        self.count = self.count.saturating_add(1);
        self.zone_clashes = self.zone_clashes.saturating_add(clashes);
        true
    }

    /// The file.
    pub(crate) fn finish(self) -> Joined {
        let text = if self.count == 0 {
            String::new()
        } else {
            let mut text = String::with_capacity(self.size());
            text.push_str(&self.header);
            text.push_str(&self.zones);
            text.push_str(&self.events);
            text.push_str(FOOTER);
            text
        };
        Joined {
            text,
            count: self.count,
            skipped: self.skipped,
            zone_clashes: self.zone_clashes,
        }
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
