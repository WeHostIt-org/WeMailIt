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
//! - **Only known components inside**: a `VEVENT` may hold `VALARM`s and a
//!   `VTIMEZONE` its `STANDARD` and `DAYLIGHT` rules, nothing else; an item
//!   with any other component inside them, or a `VCALENDAR` anywhere inside
//!   its calendar, is left out and counted (`skipped`), so the file stays
//!   one valid `VCALENDAR` and no stored text can start another.
//! - **Two definitions of one zone name** (Outlook writes `Customized Time
//!   Zone` for many zones): exact duplicates are written once; a later
//!   definition that differs is renamed within its own item (`Customized
//!   Time Zone (2)`: its `TZID` line and every `TZID=` parameter of that
//!   item's events), so no event's time shifts. Those lines are then
//!   written anew (folded at 75 octets), not byte for byte. How many zones
//!   were renamed is logged, never which.
//! - **Size** (D6): at most [`MAX_EXPORT_BYTES`] of file, and at most
//!   [`MAX_EXPORT_JSON_BYTES`] once escaped as a JSON string (the server's
//!   answer: a control character takes 6 bytes there); more is refused as
//!   too large (choose fewer dates), never cut short.
//! - **The name** (D5): the calendar's name by the app's rule for names
//!   offered for saving ([`crate::file_name::safe_filename`]), with the dates
//!   when chosen, and `.ics` ([`export_file_name`]).
//!
//! Nothing is asked of the mail server and nothing is changed.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::edit::PRODID;

/// Largest file made: 16 MB (D6).
pub const MAX_EXPORT_BYTES: usize = 16 * 1024 * 1024;
/// Largest file made, counted as escaped in a JSON string (the server's
/// answer): twice [`MAX_EXPORT_BYTES`].
pub const MAX_EXPORT_JSON_BYTES: usize = 2 * MAX_EXPORT_BYTES;
/// Exports being made at once in the whole engine. Each holds one reader
/// connection while it reads; with the searches' turns this stays below the
/// engine's readers, so exports and searches never take them all.
pub const EXPORTS_ENGINE_WIDE: usize = 1;
/// The longest an export waits for its turn, then busy.
pub const EXPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// Stored items read at once (each at most 2 MB): what an export holds of
/// the stored copy beyond the file itself, on either store.
pub(crate) const EXPORT_PAGE_ITEMS: usize = 8;
/// Index rows read at once (each at most 32 KB) to choose the items of
/// Only These Dates.
pub(crate) const EXPORT_PAGE_ROWS: usize = 64;
/// Most renamed copies of one zone name in a file (`Name (2)` …).
const MAX_ZONE_COPIES: usize = 100;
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
    // The last day is included: the same day 10 years on would make 10
    // years and a day.
    let furthest = from
        .checked_add(jiff::Span::new().years(MAX_EXPORT_YEARS))
        .map_err(|_| Error::invalid_config("to", "the dates are too far apart"))?;
    if to >= furthest {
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

/// The zone of `dates` and its days as the instants `[from, to)`.
///
/// # Errors
///
/// As [`window_of`], and field `timeZone` for a zone that is not IANA.
pub(crate) fn window_in_zone(
    dates: &ExportDates,
) -> crate::error::Result<(i64, i64, jiff::tz::TimeZone)> {
    let viewer = crate::engine::calendar_viewer_zone(&dates.time_zone)?;
    let (from, to) = window_of(dates, &viewer)?;
    Ok((from, to, viewer))
}

/// The field of `dates` the engine would refuse (`from`, `to` or
/// `timeZone`), or `None` when they are good: for the server to check them
/// before an export counts as a download.
pub fn export_dates_problem(dates: &ExportDates) -> Option<&'static str> {
    match window_in_zone(dates) {
        Ok(_) => None,
        Err(crate::error::Error::InvalidConfig { field, .. }) => Some(field),
        Err(_) => Some("to"),
    }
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
    /// A `VTIMEZONE`: its `TZID`, its text unfolded without its `TZID`
    /// line (to compare two definitions whatever their names) and its text
    /// as written.
    Zone {
        tzid: String,
        unfolded: String,
        text: String,
    },
}

/// Whether component `child` may be read inside top-level component `top`
/// (`depth` is 3 for a component directly inside it): `VALARM` in a
/// `VEVENT`, `STANDARD` and `DAYLIGHT` in a `VTIMEZONE`, nothing deeper;
/// anything inside the components that are not exported; never a
/// `VCALENDAR`.
fn allowed_inside(top: &str, child: &str, depth: usize) -> bool {
    if child == "VCALENDAR" {
        return false;
    }
    match top {
        "VEVENT" => depth == 3 && child == "VALARM",
        "VTIMEZONE" => depth == 3 && matches!(child, "STANDARD" | "DAYLIGHT"),
        _ => true,
    }
}

/// The events and time zones of item `item` (see the module docs), or
/// `None` when it cannot be split: no `VCALENDAR`, `BEGIN` and `END` that do
/// not match, nesting deeper than [`MAX_DEPTH`], a `VCALENDAR` inside it or
/// a component an event or zone may not hold ([`allowed_inside`]).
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
                if stack.len() >= MAX_DEPTH || value == "VCALENDAR" {
                    return None;
                }
                if stack.len() >= 2 && !allowed_inside(&stack[1], &value, stack.len() + 1) {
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
            line.write(text);
            if name == "TZID" && stack.len() == 2 {
                // The zone's name: not part of its definition.
                if tzid.is_empty() {
                    line.value().clone_into(tzid);
                }
                continue;
            }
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

/// The length of `text` once escaped in a JSON string (as `serde_json`
/// writes it: `\"`, `\\` and the short escapes take 2 bytes, any other
/// control character 6).
fn json_len(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if u32::from(c) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .sum()
}

/// `value` as a parameter value: quoted when it holds `;`, `:` or `,`
/// (RFC 5545 3.1; a zone name never holds a double quote that an event
/// could name).
fn param_value(value: &str) -> String {
    if value.contains([';', ':', ',']) {
        format!("\"{}\"", value.replace('"', ""))
    } else {
        value.to_owned()
    }
}

/// Logical line `text` with each `TZID=` parameter naming a zone in
/// `renames` changed to its new name, or `None` when it names none.
fn retzid_line(text: &str, renames: &HashMap<String, String>) -> Option<String> {
    // The parameters end at the first `:` outside quotes; each starts after
    // a `;` outside quotes.
    let mut quoted = false;
    let mut cuts = Vec::new();
    let mut colon = None;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => cuts.push(i),
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let mut out = String::with_capacity(text.len() + 8);
    let mut changed = false;
    let mut at = 0usize;
    for (n, &start) in cuts.iter().enumerate() {
        let end = cuts.get(n + 1).copied().unwrap_or(colon);
        let param = &text[start + 1..end];
        let new_name = param.split_once('=').and_then(|(key, value)| {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            (key.trim().eq_ignore_ascii_case("TZID"))
                .then(|| renames.get(value))
                .flatten()
        });
        if let Some(new) = new_name {
            out.push_str(&text[at..=start]);
            out.push_str("TZID=");
            out.push_str(&param_value(new));
            at = end;
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// Component text `text` with the zone names in `renames` changed in every
/// `TZID=` parameter (lines changed are written anew, folded).
fn retzid_text(text: &str, renames: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for line in logical_lines(text) {
        match retzid_line(&line.text, renames) {
            Some(changed) => push_folded(&mut out, &changed),
            None => line.write(&mut out),
        }
    }
    out
}

/// `VTIMEZONE` text `text` with its own `TZID` line naming `name`.
fn renamed_zone(text: &str, name: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut done = false;
    for line in logical_lines(text) {
        if !done && line.name() == "TZID" {
            push_folded(&mut out, &format!("TZID:{name}"));
            done = true;
        } else {
            line.write(&mut out);
        }
    }
    out
}

/// Where a zone of an item goes in the file.
enum Placed {
    /// The file already has this definition under this name.
    Known(String),
    /// A new zone under this name.
    New(String),
}

/// A calendar file being joined from stored items (D4): the header, the
/// time zones once each, the events, the end.
#[derive(Debug)]
pub(crate) struct Joiner {
    header: String,
    zones: String,
    events: String,
    /// The zones written, by name, with their definition (unfolded, without
    /// the name).
    zone_ids: HashMap<String, String>,
    max_bytes: usize,
    /// The file's length once escaped in a JSON string, its end included.
    json: usize,
    max_json: usize,
    count: u32,
    skipped: u32,
    /// Zones renamed because another definition had their name.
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
    /// A file for the calendar named `name`, at most `max_bytes` (and twice
    /// that escaped as a JSON string).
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
        let json = json_len(&header) + json_len(FOOTER);
        Self {
            header,
            zones: String::new(),
            events: String::new(),
            zone_ids: HashMap::new(),
            max_bytes,
            json,
            max_json: max_bytes.saturating_mul(2),
            count: 0,
            skipped: 0,
            zone_clashes: 0,
        }
    }

    /// The file's size so far, its end included.
    fn size(&self) -> usize {
        self.header.len() + self.zones.len() + self.events.len() + FOOTER.len()
    }

    /// The name zone `tzid` with definition `def` gets in the file: its own
    /// when free or holding the same definition, else the first free
    /// `tzid (2)`, `tzid (3)` … (or one holding the same definition);
    /// `None` past [`MAX_ZONE_COPIES`].
    fn place_zone(
        &self,
        tzid: &str,
        def: &str,
        adding: &[(String, String, String)],
    ) -> Option<Placed> {
        for copy in 1..=MAX_ZONE_COPIES {
            let name = if copy == 1 {
                tzid.to_owned()
            } else {
                format!("{tzid} ({copy})")
            };
            let known = self
                .zone_ids
                .get(&name)
                .or_else(|| adding.iter().find(|z| z.0 == name).map(|z| &z.1));
            match known {
                Some(same) if same == def => return Some(Placed::Known(name)),
                Some(_) => {}
                None => return Some(Placed::New(name)),
            }
        }
        None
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
        // What this item adds: its events, and its zones not in the file
        // yet (name, definition, text), a clashing name renamed.
        let mut zones: Vec<(String, String, String)> = Vec::new();
        let mut events: Vec<String> = Vec::new();
        let mut renames: HashMap<String, String> = HashMap::new();
        let mut names_here: HashSet<String> = HashSet::new();
        let mut clashes = 0u32;
        for part in parts {
            match part {
                Part::Event(text) => events.push(text),
                Part::Zone {
                    tzid,
                    unfolded,
                    text,
                } => {
                    // Two zones of one name in one item: its events name
                    // the first.
                    if !names_here.insert(tzid.clone()) {
                        continue;
                    }
                    match self.place_zone(&tzid, &unfolded, &zones) {
                        Some(Placed::Known(name)) => {
                            if name != tzid {
                                renames.insert(tzid, name);
                            }
                        }
                        Some(Placed::New(name)) if name == tzid => {
                            zones.push((name, unfolded, text));
                        }
                        Some(Placed::New(name)) => {
                            clashes += 1;
                            zones.push((name.clone(), unfolded, renamed_zone(&text, &name)));
                            renames.insert(tzid, name);
                        }
                        None => {
                            self.skipped = self.skipped.saturating_add(1);
                            return true;
                        }
                    }
                }
            }
        }
        let events: String = if renames.is_empty() {
            events.concat()
        } else {
            events.iter().map(|e| retzid_text(e, &renames)).collect()
        };
        let added = events.len() + zones.iter().map(|z| z.2.len()).sum::<usize>();
        let added_json = json_len(&events) + zones.iter().map(|z| json_len(&z.2)).sum::<usize>();
        if self.size().saturating_add(added) > self.max_bytes
            || self.json.saturating_add(added_json) > self.max_json
        {
            return false;
        }
        self.json += added_json;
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
