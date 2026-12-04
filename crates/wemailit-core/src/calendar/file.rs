//! Calendar files (`.ics`): a file imported by the person, or what a
//! subscribed calendar's address answered (calendar-next.html, decisions 12
//! to 15). Both are untrusted: they come from anywhere.
//!
//! [`split`] reads a whole file into one item per event identity (`UID`): a
//! `VCALENDAR` holding that identity's `VEVENT`s (a series and its changed
//! days) and the `VTIMEZONE`s they name, as a calendar server stores one
//! item. Each item is then read exactly like an item synced from a calendar
//! server (the same index, the same caps): nothing in a file is trusted
//! more than a calendar shared with the person.
//!
//! The limits hold **before** the work: a file over [`MAX_FILE_BYTES`] is
//! refused without reading it; reading stops at the first event past
//! [`MAX_FILE_EVENTS`], past [`MAX_FILE_LINES`] lines, at a line longer
//! than the reader's own limit or nested deeper than it allows. Nothing here
//! panics on any input. `VTODO`, `VJOURNAL`, `VFREEBUSY` and unknown
//! components are left out; so is everything after the first `VCALENDAR`.
//!
//! An event without a `UID` (or with one longer than [`MAX_UID_BYTES`])
//! gets one made from a digest of its own text, so the same file read again
//! gives the same identity (an import skips it as already there, a
//! subscription keeps it as the same event).

use std::collections::HashMap;
use std::fmt::Write as _;

use super::edit::PRODID;
use super::ical::{self, content_line, unescape_text};

/// Largest file read: 5 MB (decisions 12 and 15).
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Most events (`VEVENT` components) of one file (decision 15).
pub const MAX_FILE_EVENTS: usize = 2_000;
/// Most physical lines of one file.
pub const MAX_FILE_LINES: usize = 400_000;
/// Most time-zone definitions kept from one file.
pub const MAX_FILE_ZONES: usize = 500;
/// Longest `UID` kept as it is; a longer one is replaced by a digest.
pub const MAX_UID_BYTES: usize = 255;
/// Longest calendar name read from a file (`X-WR-CALNAME`), in characters.
pub const MAX_NAME_CHARS: usize = 80;
/// Largest item made of one identity; a larger one is left out.
pub const MAX_ITEM_BYTES: usize = super::write::MAX_EVENT_ITEM_BYTES;

/// Why a file cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileProblem {
    /// Over [`MAX_FILE_BYTES`], [`MAX_FILE_LINES`], a line or nesting limit.
    TooLarge,
    /// More than [`MAX_FILE_EVENTS`] events.
    TooManyEvents,
    /// Not a calendar (no `BEGIN:VCALENDAR`).
    NotCalendar,
    /// `BEGIN` and `END` do not match.
    Broken,
    /// A calendar without any event.
    NoEvents,
}

impl FileProblem {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::TooManyEvents => "too_many_events",
            Self::NotCalendar => "not_calendar",
            Self::Broken => "broken",
            Self::NoEvents => "no_events",
        }
    }

    /// What the person is told.
    pub fn reason(self) -> &'static str {
        match self {
            Self::TooLarge => "The calendar is larger than 5 MB.",
            Self::TooManyEvents => "The calendar has more than 2,000 events.",
            Self::NotCalendar => "This is not a calendar file (.ics).",
            Self::Broken => "The calendar file is damaged and cannot be read.",
            Self::NoEvents => "The calendar has no events.",
        }
    }
}

/// One event identity of a file, as one calendar item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileItem {
    /// Its `UID` (or the one made for it).
    pub uid: String,
    /// The item: a `VCALENDAR` with its events and the zones they name.
    pub raw: Vec<u8>,
    /// Its `VEVENT`s (the series and its changed days).
    pub events: u32,
}

/// A file read into items.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarFile {
    /// The calendar's own name (`X-WR-CALNAME`), cleaned, if it has one.
    pub name: Option<String>,
    /// The items, in the order their identity first appears.
    pub items: Vec<FileItem>,
    /// Identities left out: their item would be over [`MAX_ITEM_BYTES`].
    pub left_out: u32,
    /// Every `VEVENT` of the file.
    pub events: u32,
}

/// A logical line: where its physical lines are in the text, and its
/// unfolded content.
struct Logical {
    start: usize,
    end: usize,
    text: String,
}

/// One top-level component of the `VCALENDAR` being collected.
#[derive(Default)]
struct Block {
    name: String,
    /// Line numbers (into the logical lines), `BEGIN` to `END`.
    first: usize,
    last: usize,
    uid: Option<String>,
    /// `TZID` of a `VTIMEZONE`.
    tzid: Option<String>,
    /// Zones the event names (`TZID=` parameters).
    zones: Vec<String>,
}

/// The logical lines of `text`, within the limits.
fn logical_lines(text: &str) -> Result<Vec<Logical>, FileProblem> {
    let mut out: Vec<Logical> = Vec::new();
    let mut at = 0usize;
    let mut physical = 0usize;
    while at < text.len() {
        let rest = text.get(at..).ok_or(FileProblem::Broken)?;
        let len = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let line = rest.get(..len).ok_or(FileProblem::Broken)?;
        physical += 1;
        if physical > MAX_FILE_LINES {
            return Err(FileProblem::TooLarge);
        }
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        if let Some(cont) = content
            .strip_prefix(' ')
            .or_else(|| content.strip_prefix('\t'))
        {
            if let Some(last) = out.last_mut() {
                if last.text.len() + cont.len() > ical::MAX_LINE_BYTES {
                    return Err(FileProblem::TooLarge);
                }
                last.text.push_str(cont);
                last.end = at + len;
                at += len;
                continue;
            }
        }
        if content.len() > ical::MAX_LINE_BYTES {
            return Err(FileProblem::TooLarge);
        }
        if !content.trim().is_empty() {
            out.push(Logical {
                start: at,
                end: at + len,
                text: content.to_owned(),
            });
        }
        at += len;
    }
    Ok(out)
}

/// A `UID` made from the digest of an event's own text.
fn made_uid(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let mut out = String::from("wemailit-import-");
    for b in digest.as_ref().iter().take(16) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The `UID` kept: trimmed, at most [`MAX_UID_BYTES`], without control
/// characters; else `None`.
fn usable_uid(value: &str) -> Option<String> {
    let uid = value.trim();
    (!uid.is_empty() && uid.len() <= MAX_UID_BYTES && !uid.chars().any(char::is_control))
        .then(|| uid.to_owned())
}

/// The calendar's name, one plain line of at most [`MAX_NAME_CHARS`].
fn clean_name(value: &str) -> Option<String> {
    let name = crate::contacts::vcard::clean_line(&unescape_text(value), MAX_NAME_CHARS);
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Reads `raw` into one item per event identity (see the module docs).
///
/// # Errors
///
/// [`FileProblem`] when the file cannot be read within the limits.
#[allow(clippy::too_many_lines)] // one pass over the lines, kept together
pub fn split(raw: &[u8]) -> Result<CalendarFile, FileProblem> {
    if raw.len() > MAX_FILE_BYTES {
        return Err(FileProblem::TooLarge);
    }
    let text = String::from_utf8_lossy(raw);
    let text = crate::nul_text::clean(text.into_owned());
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned();
    let lines = logical_lines(&text)?;

    let mut stack: Vec<String> = Vec::new();
    let mut seen_calendar = false;
    let mut name: Option<String> = None;
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<Block> = None;
    let mut events = 0usize;
    let mut zones_kept = 0usize;
    for (n, line) in lines.iter().enumerate() {
        let Some(prop) = content_line(&line.text) else {
            continue;
        };
        match prop.name.as_str() {
            "BEGIN" => {
                let comp = prop.value.trim().to_ascii_uppercase();
                if stack.is_empty() {
                    if seen_calendar {
                        // Anything after the first VCALENDAR is left out.
                        break;
                    }
                    if comp != "VCALENDAR" {
                        return Err(FileProblem::NotCalendar);
                    }
                    seen_calendar = true;
                } else if stack.len() >= ical::MAX_DEPTH {
                    return Err(FileProblem::TooLarge);
                } else if stack.len() == 1 {
                    if comp == "VEVENT" {
                        events += 1;
                        if events > MAX_FILE_EVENTS {
                            return Err(FileProblem::TooManyEvents);
                        }
                    }
                    current = Some(Block {
                        name: comp.clone(),
                        first: n,
                        last: n,
                        ..Block::default()
                    });
                }
                stack.push(comp);
            }
            "END" => {
                let comp = prop.value.trim().to_ascii_uppercase();
                let Some(open) = stack.pop() else {
                    return Err(FileProblem::Broken);
                };
                if open != comp {
                    return Err(FileProblem::Broken);
                }
                if stack.len() == 1 {
                    if let Some(mut block) = current.take() {
                        block.last = n;
                        let keep = match block.name.as_str() {
                            "VEVENT" => true,
                            "VTIMEZONE" => {
                                zones_kept += 1;
                                block.tzid.is_some() && zones_kept <= MAX_FILE_ZONES
                            }
                            _ => false,
                        };
                        if keep {
                            blocks.push(block);
                        }
                    }
                }
                if stack.is_empty() {
                    // The end of the VCALENDAR: nothing after it is read.
                    break;
                }
            }
            _ => match (stack.len(), current.as_mut()) {
                (1, _) => {
                    if prop.name == "X-WR-CALNAME" && name.is_none() {
                        name = clean_name(&prop.value);
                    }
                }
                (2, Some(block)) if block.name == "VEVENT" => {
                    if prop.name == "UID" && block.uid.is_none() {
                        block.uid = Some(prop.value.clone());
                    }
                    if let Some(zone) = prop.param("TZID") {
                        let zone = zone.trim().to_owned();
                        if !zone.is_empty() && !block.zones.contains(&zone) {
                            block.zones.push(zone);
                        }
                    }
                }
                (2, Some(block))
                    if block.name == "VTIMEZONE" && prop.name == "TZID" && block.tzid.is_none() =>
                {
                    let zone = prop.value.trim();
                    if !zone.is_empty() {
                        block.tzid = Some(zone.to_owned());
                    }
                }
                _ => {}
            },
        }
    }
    if !seen_calendar {
        return Err(FileProblem::NotCalendar);
    }
    if !stack.is_empty() {
        return Err(FileProblem::Broken);
    }
    if events == 0 {
        return Err(FileProblem::NoEvents);
    }

    // The text of a block: its physical lines, each ended with CRLF.
    let block_text = |b: &Block| -> String {
        let (Some(first), Some(last)) = (lines.get(b.first), lines.get(b.last)) else {
            return String::new();
        };
        let body = text.get(first.start..last.end).unwrap_or_default();
        let mut out = String::with_capacity(body.len() + 64);
        for physical in body.split('\n') {
            let physical = physical.strip_suffix('\r').unwrap_or(physical);
            if physical.is_empty() {
                continue;
            }
            out.push_str(physical);
            out.push_str("\r\n");
        }
        out
    };

    let mut zones: HashMap<String, String> = HashMap::new();
    for b in blocks.iter().filter(|b| b.name == "VTIMEZONE") {
        if let Some(id) = &b.tzid {
            zones.entry(id.clone()).or_insert_with(|| block_text(b));
        }
    }
    // Events grouped by identity, in the order each first appears.
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&Block>> = HashMap::new();
    let mut made: HashMap<String, String> = HashMap::new();
    for b in blocks.iter().filter(|b| b.name == "VEVENT") {
        let uid = if let Some(uid) = b.uid.as_deref().and_then(usable_uid) {
            uid
        } else {
            let own = block_text(b);
            let uid = made_uid(&own);
            made.insert(uid.clone(), own);
            uid
        };
        if !groups.contains_key(&uid) {
            order.push(uid.clone());
        }
        groups.entry(uid).or_default().push(b);
    }
    let mut out = CalendarFile {
        name,
        events: u32::try_from(events).unwrap_or(u32::MAX),
        ..CalendarFile::default()
    };
    for uid in order {
        let Some(group) = groups.get(&uid) else {
            continue;
        };
        let mut item = String::new();
        item.push_str("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
        let _ = write!(item, "PRODID:{PRODID}\r\n");
        let mut named: Vec<&str> = Vec::new();
        for b in group {
            for z in &b.zones {
                if !named.contains(&z.as_str()) {
                    named.push(z);
                }
            }
        }
        for z in named {
            if let Some(def) = zones.get(z) {
                item.push_str(def);
            }
        }
        let generated = made.contains_key(&uid);
        for b in group {
            let mut own = block_text(b);
            if generated {
                // The event gets the identity made for it.
                own = with_uid(&own, &uid);
            }
            item.push_str(&own);
        }
        item.push_str("END:VCALENDAR\r\n");
        if item.len() > MAX_ITEM_BYTES {
            out.left_out += 1;
            continue;
        }
        out.items.push(FileItem {
            uid,
            raw: item.into_bytes(),
            events: u32::try_from(group.len()).unwrap_or(u32::MAX),
        });
    }
    Ok(out)
}

/// `event` (one `VEVENT`'s text, CRLF lines) with its `UID` lines left out
/// and `UID:uid` written after its `BEGIN` line.
fn with_uid(event: &str, uid: &str) -> String {
    let mut out = String::with_capacity(event.len() + uid.len() + 8);
    let mut depth = 0usize;
    let mut skipping = false;
    for line in event.split_inclusive("\r\n") {
        let folded = line.starts_with(' ') || line.starts_with('\t');
        if folded {
            if !skipping {
                out.push_str(line);
            }
            continue;
        }
        skipping = false;
        let upper = line.trim_end().to_ascii_uppercase();
        if upper.starts_with("BEGIN:") {
            depth += 1;
            out.push_str(line);
            if depth == 1 {
                let _ = write!(out, "UID:{uid}\r\n");
            }
            continue;
        }
        if upper.starts_with("END:") {
            depth = depth.saturating_sub(1);
            out.push_str(line);
            continue;
        }
        if depth == 1 && (upper.starts_with("UID:") || upper.starts_with("UID;")) {
            skipping = true;
            continue;
        }
        out.push_str(line);
    }
    out
}

/// What an import preview shows of one item ([`FileItem::raw`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemFacts {
    pub summary: String,
    pub location: String,
    pub start: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
    pub repeats: bool,
    /// Organizer and attendees named in its main event (each once).
    pub people: u32,
    /// The keys of its events ([`super::event::event_key`]); empty when it
    /// cannot be read as events.
    pub keys: Vec<String>,
}

/// The facts of an item for an import preview (read inside a panic guard,
/// as every stored item: a panic makes it unreadable, nothing more).
pub(crate) fn facts(raw: &[u8]) -> ItemFacts {
    let (summary, start, all_day, start_date) = super::edit::summary_of(raw);
    let keys = super::event::index_rows_guarded(raw).map_or_else(
        |_| Vec::new(),
        |rows| rows.into_iter().map(|r| r.key).collect(),
    );
    let mut location = String::new();
    let mut repeats = false;
    let mut people = 0u32;
    if let Ok(cal) = ical::parse(raw) {
        let main = cal
            .children
            .iter()
            .find(|c| c.name == "VEVENT" && c.first("RECURRENCE-ID").is_none())
            .or_else(|| cal.children.iter().find(|c| c.name == "VEVENT"));
        if let Some(v) = main {
            location = v.first("LOCATION").map_or_else(String::new, |p| {
                crate::contacts::vcard::clean_line(&unescape_text(&p.value), MAX_NAME_CHARS * 2)
            });
            repeats = v.first("RRULE").is_some() || v.first("RDATE").is_some();
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for p in v.all("ORGANIZER").chain(v.all("ATTENDEE")).take(10_000) {
                let who = p.value.trim().to_ascii_lowercase();
                if !who.is_empty() {
                    seen.insert(who);
                }
            }
            people = u32::try_from(seen.len()).unwrap_or(u32::MAX);
        }
    }
    ItemFacts {
        summary,
        location,
        start,
        all_day,
        start_date,
        repeats,
        people,
        keys,
    }
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod tests;
