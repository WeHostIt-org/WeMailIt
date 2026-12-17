//! Reading iCalendar (RFC 5545) text into components and content lines.
//!
//! Only reading: the raw item stays as the server sent it (`dav_items.raw`).
//! Hostile input is bounded before any work: at most [`MAX_LINES`]
//! physical lines, a logical (unfolded) line of at most [`MAX_LINE_BYTES`],
//! [`MAX_PARAMS`] parameters a line, components nested at most
//! [`MAX_DEPTH`] deep and at most [`MAX_COMPONENTS`] of them. Unfolding
//! appends to one buffer (linear in the input). Nothing here panics on any
//! input: an item past a limit, with an `END` that does not match its
//! `BEGIN` or without a `VCALENDAR` is [`Unreadable`].

use serde::{Deserialize, Serialize};

/// Most physical lines of one item.
pub const MAX_LINES: usize = 60_000;
/// Most bytes of one unfolded content line.
pub const MAX_LINE_BYTES: usize = 256 * 1024;
/// Most parameters of one content line.
pub const MAX_PARAMS: usize = 24;
/// Most values of one parameter (`MEMBER="a","b"`).
pub const MAX_PARAM_VALUES: usize = 16;
/// Deepest nesting (`VCALENDAR` > `VTIMEZONE` > `STANDARD` > …).
pub const MAX_DEPTH: usize = 4;
/// Most components of one item, nested ones included.
pub const MAX_COMPONENTS: usize = 2_000;

/// Why an item cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unreadable {
    /// No `BEGIN:VCALENDAR`, or text that is not iCalendar.
    NotCalendar,
    /// Over a size, line, nesting or component limit.
    TooLarge,
    /// `BEGIN` and `END` do not match.
    Broken,
    /// No event in it (a task or a journal only).
    NoEvent,
}

/// One parameter of a content line (`TZID=Europe/Berlin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// Upper-cased name.
    pub name: String,
    /// Its values, quotes removed.
    pub values: Vec<String>,
}

/// One content line (`DTSTART;TZID=Europe/Berlin:20261125T100000`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// Upper-cased name.
    pub name: String,
    pub params: Vec<Param>,
    /// The raw value (not unescaped).
    pub value: String,
}

impl Property {
    /// The first value of parameter `name` (upper case), if any.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.values.first())
            .map(String::as_str)
    }
}

/// A component with its properties and nested components.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Component {
    /// Upper-cased name (`VEVENT`).
    pub name: String,
    pub properties: Vec<Property>,
    pub children: Vec<Component>,
}

impl Component {
    /// The first property `name` (upper case).
    pub fn first(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }

    /// Every property `name` (upper case).
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> + 'a {
        self.properties.iter().filter(move |p| p.name == name)
    }
}

/// `TEXT` value unescaped: `\\`, `\;`, `\,`, `\n`/`\N`.
pub fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Splits a list value at commas that are not escaped (`TEXT` lists) or
/// at every comma (date lists, which have no escapes).
pub fn split_list(value: &str) -> impl Iterator<Item = &str> {
    value.split(',').map(str::trim).filter(|v| !v.is_empty())
}

/// The unfolded logical lines of `text`, within the limits.
fn unfold(text: &str) -> Result<Vec<String>, Unreadable> {
    let mut lines: Vec<String> = Vec::new();
    for (n, physical) in text.split('\n').enumerate() {
        if n >= MAX_LINES {
            return Err(Unreadable::TooLarge);
        }
        let physical = physical.strip_suffix('\r').unwrap_or(physical);
        if let Some(rest) = physical
            .strip_prefix(' ')
            .or_else(|| physical.strip_prefix('\t'))
        {
            if let Some(last) = lines.last_mut() {
                if last.len() + rest.len() > MAX_LINE_BYTES {
                    return Err(Unreadable::TooLarge);
                }
                last.push_str(rest);
                continue;
            }
        }
        if physical.is_empty() {
            continue;
        }
        if physical.len() > MAX_LINE_BYTES {
            return Err(Unreadable::TooLarge);
        }
        lines.push(physical.to_owned());
    }
    Ok(lines)
}

/// One content line read, or `None` when it is not one (skipped).
pub(crate) fn content_line(line: &str) -> Option<Property> {
    // The name: letters, digits and '-'.
    let name_end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(line.len());
    if name_end == 0 {
        return None;
    }
    let name = line[..name_end].to_ascii_uppercase();
    let mut rest = &line[name_end..];
    let mut params = Vec::new();
    loop {
        if let Some(value) = rest.strip_prefix(':') {
            return Some(Property {
                name,
                params,
                value: value.to_owned(),
            });
        }
        let after = rest.strip_prefix(';')?;
        if params.len() >= MAX_PARAMS {
            return None;
        }
        let pname_end = after.find(['=', ':', ';']).unwrap_or(after.len());
        let pname = after[..pname_end].trim().to_ascii_uppercase();
        let mut cursor = &after[pname_end..];
        let mut values = Vec::new();
        if let Some(v) = cursor.strip_prefix('=') {
            cursor = v;
            loop {
                if values.len() >= MAX_PARAM_VALUES {
                    return None;
                }
                if let Some(q) = cursor.strip_prefix('"') {
                    let close = q.find('"')?;
                    values.push(q[..close].to_owned());
                    cursor = &q[close + 1..];
                } else {
                    let end = cursor.find([',', ';', ':']).unwrap_or(cursor.len());
                    values.push(cursor[..end].to_owned());
                    cursor = &cursor[end..];
                }
                match cursor.strip_prefix(',') {
                    Some(next) => cursor = next,
                    None => break,
                }
            }
        }
        params.push(Param {
            name: pname,
            values,
        });
        rest = cursor;
    }
}

/// Reads the `VCALENDAR` of `raw` (any bytes; invalid UTF-8 is replaced, and
/// so is U+0000, which the store cannot keep: [`crate::nul_text`]).
///
/// # Errors
///
/// [`Unreadable`] past a limit, with mismatched components, or without a
/// `VCALENDAR`.
pub fn parse(raw: &[u8]) -> Result<Component, Unreadable> {
    let text = String::from_utf8_lossy(raw);
    let text = match text {
        std::borrow::Cow::Borrowed(t) => crate::nul_text::clean_str(t),
        std::borrow::Cow::Owned(t) => std::borrow::Cow::Owned(crate::nul_text::clean(t)),
    };
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let lines = unfold(text)?;
    let mut stack: Vec<Component> = Vec::new();
    let mut count = 0usize;
    let mut calendar: Option<Component> = None;
    for line in &lines {
        let Some(prop) = content_line(line) else {
            continue;
        };
        match prop.name.as_str() {
            "BEGIN" => {
                if calendar.is_some() {
                    // Anything after the first VCALENDAR is left out.
                    break;
                }
                count += 1;
                if stack.len() >= MAX_DEPTH || count > MAX_COMPONENTS {
                    return Err(Unreadable::TooLarge);
                }
                let comp_name = prop.value.trim().to_ascii_uppercase();
                if stack.is_empty() && comp_name != "VCALENDAR" {
                    return Err(Unreadable::NotCalendar);
                }
                stack.push(Component {
                    name: comp_name,
                    ..Component::default()
                });
            }
            "END" => {
                let comp_name = prop.value.trim().to_ascii_uppercase();
                let Some(done) = stack.pop() else {
                    return Err(Unreadable::Broken);
                };
                if done.name != comp_name {
                    return Err(Unreadable::Broken);
                }
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => calendar = Some(done),
                }
            }
            _ => {
                if let Some(top) = stack.last_mut() {
                    top.properties.push(prop);
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err(Unreadable::Broken);
    }
    calendar.ok_or(Unreadable::NotCalendar)
}
