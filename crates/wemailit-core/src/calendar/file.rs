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
//! gets one made from a digest of its own text (without the lines a program
//! rewrites each time it writes the file: `DTSTAMP`, `LAST-MODIFIED`,
//! `SEQUENCE`, `CREATED`), so the same file read again gives the same
//! identity (an import skips it as already there, a subscription keeps it
//! as the same event).
//!
//! **Memory and work are bounded** whatever the file holds (security review
//! H1 and M1): at most [`MAX_FILE_ZONES`] time-zone definitions are kept,
//! each at most [`MAX_ZONE_BYTES`]; an event carries at most
//! [`MAX_ITEM_ZONES`] zones (looked up in sets, never by scanning lists);
//! an item stops growing at [`MAX_ITEM_BYTES`] and is left out; all items
//! together stay under [`MAX_TOTAL_ITEM_BYTES`], else the file is refused
//! as too large; and reading stops at a deadline ([`READ_TIME_LIMIT`]).
//!
//! **One meaning for every reader** (security review M2): a lone carriage
//! return is a line break here, so it is written as `CRLF` (a calendar
//! server that breaks lines at it reads what WeMailIt read); every other
//! control character, and the Unicode line and paragraph separators, become
//! a space. [`safe_to_send`] checks an item once more right before it is
//! written to the mail server.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use super::edit::PRODID;
use super::ical::{self, content_line, unescape_text};

/// Largest file read: 5 MB (decisions 12 and 15).
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Most events (`VEVENT` components) of one file (decision 15).
pub const MAX_FILE_EVENTS: usize = 2_000;
/// Most physical lines of one file.
pub const MAX_FILE_LINES: usize = 400_000;
/// Most time-zone definitions kept from one file.
pub const MAX_FILE_ZONES: usize = 100;
/// Largest time-zone definition kept (a larger one is left out).
pub const MAX_ZONE_BYTES: usize = 64 * 1024;
/// Most zones one event names, and one item carries (others are left out).
pub const MAX_ITEM_ZONES: usize = 50;
/// Most bytes of all the items of one file together: past this the file is
/// refused as too large, so a 5 MB file never becomes much more in memory.
pub const MAX_TOTAL_ITEM_BYTES: usize = 4 * MAX_FILE_BYTES;
/// Longest one file is read for (split into items, and for an import the
/// facts of each); past it the file is refused as too complex.
pub const READ_TIME_LIMIT: Duration = Duration::from_secs(10);
/// Lines a program rewrites each time it writes a file: left out of the
/// digest a made identity comes from.
const RESTAMPED: [&str; 4] = ["DTSTAMP", "LAST-MODIFIED", "SEQUENCE", "CREATED"];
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
    /// A calendar without any event (refused for an import only: a
    /// subscribed calendar may be empty).
    NoEvents,
    /// Reading it took longer than [`READ_TIME_LIMIT`].
    TooComplex,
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
            Self::TooComplex => "too_complex",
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
            Self::TooComplex => "The calendar is too complex for WeMailIt to read.",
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
    /// The calendar's own time zone (`X-WR-TIMEZONE`), when it names an
    /// IANA zone WeMailIt knows: a subscription places the times its
    /// events write without a zone in it ([`super::edit::with_calendar_zone`]).
    pub zone: Option<String>,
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
    /// Zones the event names (`TZID=` parameters), in order, at most
    /// [`MAX_ITEM_ZONES`].
    zones: Vec<String>,
    /// The same zones, to look them up.
    zone_set: HashSet<String>,
}

/// `text` with one meaning for every reader: a lone `\r` becomes `\r\n`;
/// every other control character but tab and line feed, and U+2028 and
/// U+2029, becomes a space.
fn plain_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push_str("\r\n");
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' | '\t' => out.push(c),
            '\u{2028}' | '\u{2029}' => out.push(' '),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Whether `body`, an item about to be written to the calendar server, can
/// only be read one way and names nobody (security review M2, recheck N1):
///
/// - every line ends with `CRLF` (no lone `\r` or `\n`), no other control
///   character but tab, no U+0085, U+2028 or U+2029;
/// - read after unfolding, every line has a plain name (letters, digits and
///   `-`; a grouped name such as `X.ATTENDEE` is refused, whatever a reader
///   would make of it), and none is `ORGANIZER`, `ATTENDEE` or `METHOD`;
/// - the components are one `VCALENDAR` holding only `VEVENT`s and
///   `VTIMEZONE`s, a `VEVENT` holding only `VALARM`s, a `VTIMEZONE` only
///   `STANDARD` and `DAYLIGHT`, and nothing inside those: no event hides
///   inside a time zone or another event.
pub(crate) fn safe_to_send(body: &[u8]) -> bool {
    reads_plainly(body, false)
}

/// Whether the invitation item `body` (as [`super::itip::cleaned_item`]
/// stores it) can only be read one way: the rules of [`safe_to_send`],
/// except that its people are allowed and its lines may end with `LF`
/// alone (as mail delivers them). Security recheck N1: no grouped name
/// (`X.ATTENDEE`), no lone `CR` hiding a line, no component nested in an
/// event but a reminder, so nothing WeMailIt does not read can come back
/// in a copy made from it.
pub(crate) fn reads_one_way(body: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let unix = text.replace("\r\n", "\n");
    if unix.contains('\r') {
        return false;
    }
    reads_plainly(unix.replace('\n', "\r\n").as_bytes(), true)
}

/// [`safe_to_send`], with `people`: `ORGANIZER` and `ATTENDEE` allowed.
fn reads_plainly(body: &[u8], people: bool) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        let ok = match b {
            b'\r' => bytes.get(i + 1) == Some(&b'\n'),
            b'\n' => i > 0 && bytes.get(i - 1) == Some(&b'\r'),
            b'\t' => true,
            b if b < 0x20 || b == 0x7f => false,
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    if text.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
        return false;
    }
    // Logical lines: a line starting with a space or tab continues the one
    // before it (the byte checks above made every break a CRLF).
    let mut lines: Vec<String> = Vec::new();
    for physical in text.split("\r\n") {
        if let Some(cont) = physical
            .strip_prefix(' ')
            .or_else(|| physical.strip_prefix('\t'))
        {
            match lines.last_mut() {
                Some(last) => last.push_str(cont),
                None => return false,
            }
        } else if !physical.is_empty() {
            lines.push(physical.to_owned());
        }
    }
    let mut stack: Vec<String> = Vec::new();
    let mut calendar_seen = false;
    for line in &lines {
        let end = line.find([':', ';']).unwrap_or(line.len());
        let name = line.get(..end).unwrap_or("");
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
        let name = name.to_ascii_uppercase();
        let value = line
            .split_once(':')
            .map_or("", |(_, v)| v)
            .trim()
            .to_ascii_uppercase();
        match name.as_str() {
            "ORGANIZER" | "ATTENDEE" if people => {}
            "ORGANIZER" | "ATTENDEE" | "METHOD" => return false,
            "BEGIN" => {
                let allowed = match stack.last().map(String::as_str) {
                    // One calendar only.
                    None => value == "VCALENDAR" && !calendar_seen,
                    Some("VCALENDAR") => value == "VEVENT" || value == "VTIMEZONE",
                    Some("VEVENT") => value == "VALARM",
                    Some("VTIMEZONE") => value == "STANDARD" || value == "DAYLIGHT",
                    Some(_) => false,
                };
                if !allowed {
                    return false;
                }
                calendar_seen = true;
                stack.push(value);
            }
            "END" => {
                if stack.pop().as_deref() != Some(value.as_str()) {
                    return false;
                }
            }
            _ if stack.is_empty() => return false,
            _ => {}
        }
    }
    stack.is_empty()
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

/// A `UID` made from the digest of an event's own logical lines, leaving
/// out those a program rewrites each time ([`RESTAMPED`]).
fn made_uid(lines: &[Logical]) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    for line in lines {
        let restamped =
            content_line(&line.text).is_some_and(|p| RESTAMPED.contains(&p.name.as_str()));
        if !restamped {
            ctx.update(line.text.as_bytes());
            ctx.update(b"\n");
        }
    }
    let digest = ctx.finish();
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

/// Reads `raw` into one item per event identity (see the module docs),
/// within [`READ_TIME_LIMIT`]. A calendar without events is read as one
/// without items (`events` 0): an import refuses it, a subscription may be
/// empty.
///
/// # Errors
///
/// [`FileProblem`] when the file cannot be read within the limits.
pub fn split(raw: &[u8]) -> Result<CalendarFile, FileProblem> {
    split_before(raw, Instant::now() + READ_TIME_LIMIT)
}

/// [`split`], stopping at `deadline` ([`FileProblem::TooComplex`]).
///
/// # Errors
///
/// [`FileProblem`] when the file cannot be read within the limits.
#[allow(clippy::too_many_lines)] // one pass over the lines, kept together
pub fn split_before(raw: &[u8], deadline: Instant) -> Result<CalendarFile, FileProblem> {
    if raw.len() > MAX_FILE_BYTES {
        return Err(FileProblem::TooLarge);
    }
    let text = String::from_utf8_lossy(raw);
    let text = crate::nul_text::clean(text.into_owned());
    let text = plain_breaks(text.strip_prefix('\u{FEFF}').unwrap_or(&text));
    let lines = logical_lines(&text)?;
    let late = || Instant::now() > deadline;

    let mut stack: Vec<String> = Vec::new();
    let mut seen_calendar = false;
    let mut name: Option<String> = None;
    let mut zone: Option<String> = None;
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<Block> = None;
    let mut events = 0usize;
    let mut zones_kept = 0usize;
    for (n, line) in lines.iter().enumerate() {
        if n % 1_024 == 0 && late() {
            return Err(FileProblem::TooComplex);
        }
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
                                let bytes = match (lines.get(block.first), lines.get(n)) {
                                    (Some(a), Some(b)) => b.end.saturating_sub(a.start),
                                    _ => usize::MAX,
                                };
                                let keep = block.tzid.is_some()
                                    && bytes <= MAX_ZONE_BYTES
                                    && zones_kept < MAX_FILE_ZONES;
                                zones_kept += usize::from(keep);
                                keep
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
                    if prop.name == "X-WR-TIMEZONE" && zone.is_none() {
                        let value = prop.value.trim();
                        if super::known_zone(value) {
                            // As the zone database writes it (code review
                            // F9: `america/new_york` is `America/New_York`).
                            let canonical = jiff::tz::TimeZone::get(value)
                                .ok()
                                .and_then(|tz| tz.iana_name().map(str::to_owned));
                            zone = Some(canonical.unwrap_or_else(|| value.to_owned()));
                        }
                    }
                }
                (2, Some(block)) if block.name == "VEVENT" => {
                    if prop.name == "UID" && block.uid.is_none() {
                        block.uid = Some(prop.value.clone());
                    }
                    if let Some(zone) = prop.param("TZID") {
                        let zone = zone.trim();
                        if !zone.is_empty()
                            && block.zones.len() < MAX_ITEM_ZONES
                            && block.zone_set.insert(zone.to_owned())
                        {
                            block.zones.push(zone.to_owned());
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
        return Ok(CalendarFile {
            name,
            zone,
            ..CalendarFile::default()
        });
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
    let mut made: HashSet<String> = HashSet::new();
    for b in blocks.iter().filter(|b| b.name == "VEVENT") {
        let uid = if let Some(uid) = b.uid.as_deref().and_then(usable_uid) {
            uid
        } else {
            let uid = made_uid(lines.get(b.first..=b.last).unwrap_or_default());
            made.insert(uid.clone());
            uid
        };
        if !groups.contains_key(&uid) {
            order.push(uid.clone());
        }
        groups.entry(uid).or_default().push(b);
    }
    let mut out = CalendarFile {
        name,
        zone,
        events: u32::try_from(events).unwrap_or(u32::MAX),
        ..CalendarFile::default()
    };
    let mut total = 0usize;
    for uid in order {
        if late() {
            return Err(FileProblem::TooComplex);
        }
        let Some(group) = groups.get(&uid) else {
            continue;
        };
        let Some(item) = build_item(&uid, group, &zones, made.contains(&uid), &block_text) else {
            out.left_out += 1;
            continue;
        };
        total = total.saturating_add(item.len());
        if total > MAX_TOTAL_ITEM_BYTES {
            return Err(FileProblem::TooLarge);
        }
        out.items.push(FileItem {
            uid,
            raw: item.into_bytes(),
            events: u32::try_from(group.len()).unwrap_or(u32::MAX),
        });
    }
    Ok(out)
}

/// The item of identity `uid`: a `VCALENDAR` with the zones its events
/// name (each once, at most [`MAX_ITEM_ZONES`]) and its events, `generated`
/// when the identity was made for it. `None` as soon as it would pass
/// [`MAX_ITEM_BYTES`] (it never grows past that).
fn build_item(
    uid: &str,
    group: &[&Block],
    zones: &HashMap<String, String>,
    generated: bool,
    block_text: &dyn Fn(&Block) -> String,
) -> Option<String> {
    fn add(item: &mut String, part: &str) -> Option<()> {
        if item.len().saturating_add(part.len()) > MAX_ITEM_BYTES {
            return None;
        }
        item.push_str(part);
        Some(())
    }
    let mut item = String::new();
    add(&mut item, "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n")?;
    add(&mut item, &format!("PRODID:{PRODID}\r\n"))?;
    let mut named: HashSet<&str> = HashSet::new();
    for b in group {
        for z in &b.zones {
            if named.len() >= MAX_ITEM_ZONES {
                break;
            }
            if named.insert(z.as_str()) {
                if let Some(def) = zones.get(z) {
                    add(&mut item, def)?;
                }
            }
        }
    }
    for b in group {
        let mut own = block_text(b);
        if generated {
            // The event gets the identity made for it.
            own = with_uid(&own, uid);
        }
        add(&mut item, &own)?;
    }
    add(&mut item, "END:VCALENDAR\r\n")?;
    Some(item)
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
    /// When its main event ends (Unix seconds; `start` when it has no
    /// length).
    pub end: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
    pub repeats: bool,
    /// Organizer and attendees named in its main event (each once).
    pub people: u32,
    /// The keys of its events ([`super::event::event_key`]); empty when it
    /// cannot be read as events.
    pub keys: Vec<String>,
}

/// A file read for an import: its items and the facts of each, all within
/// one [`READ_TIME_LIMIT`]. A calendar without events is refused here.
///
/// # Errors
///
/// [`FileProblem`] when the file cannot be read within the limits, or has
/// no events.
pub(crate) fn read_for_import(raw: &[u8]) -> Result<(CalendarFile, Vec<ItemFacts>), FileProblem> {
    let deadline = Instant::now() + READ_TIME_LIMIT;
    let file = split_before(raw, deadline)?;
    if file.events == 0 {
        return Err(FileProblem::NoEvents);
    }
    let mut facts_of = Vec::with_capacity(file.items.len());
    for item in &file.items {
        if Instant::now() > deadline {
            return Err(FileProblem::TooComplex);
        }
        facts_of.push(facts(&item.raw, &item.uid));
    }
    Ok((file, facts_of))
}

/// The facts of item `raw` of identity `uid` for an import preview (read
/// inside a panic guard, as every stored item: a panic makes it
/// unreadable, nothing more).
pub(crate) fn facts(raw: &[u8], uid: &str) -> ItemFacts {
    let (summary, start, all_day, start_date) = super::edit::summary_of(raw);
    let rows = super::event::index_rows_guarded(raw).unwrap_or_default();
    let main = super::event::event_key(Some(uid), None);
    let length = rows
        .iter()
        .find(|r| r.key == main)
        .or_else(|| rows.first())
        .and_then(|r| serde_json::from_str::<super::event::Indexed>(&r.data).ok())
        .map_or(0, |ev| {
            ev.dur_days
                .saturating_mul(86_400)
                .saturating_add(ev.dur_secs)
                .max(0)
        });
    let end = start.saturating_add(length);
    let keys: Vec<String> = rows.into_iter().map(|r| r.key).collect();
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
        end,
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
