//! Reads a script back into [`Rule`]s, but only a script that
//! [`write_script_with`](super::write_script_with) produced, byte for byte
//! (line endings aside).
//!
//! The reader is not a Sieve parser. It takes the rules from the
//! `# wemailit:rule {json}` comment lines, writes them again with the writer and
//! compares the result with the script. Anything else — a script made in SOGo,
//! Roundcube or by hand, a WeMailIt script someone edited, another format — is
//! [`ScriptReading::MadeElsewhere`], returned as the caller's own bytes,
//! untouched. Nothing is guessed, so a hand edit can never be "read" as
//! something it is not, and saving can never silently drop it.
//!
//! A consequence until scripts made elsewhere can be merged (see
//! [`Elsewhere`]): a single line added to WeMailIt's script by another tool
//! makes the whole script [`Elsewhere::Changed`], and WeMailIt's rules in it
//! are read-only until then.

use super::model::Rule;
use super::vacation::{starts_text, Guards, Vacation, VACATION_FORMAT, VACATION_PREFIX};
use super::writer::{header_line, write_script_guarded, WriteOptions};
use super::{FORMAT_VERSION, HEADER_PREFIX, MAX_RULES, MAX_SCRIPT_BYTES, RULE_PREFIX};

/// What a script is, for WeMailIt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptReading<'a> {
    /// Exactly what WeMailIt wrote for these rules, in order.
    Ours(Vec<Rule>),
    /// Empty or only white space: nothing would be lost by overwriting it.
    /// (A script with only comments is [`ScriptReading::MadeElsewhere`]: the
    /// comments are someone's text.)
    Nothing {
        /// The script as given.
        script: &'a [u8],
    },
    /// Anything else. `script` is the input, unchanged. Must not be
    /// overwritten.
    MadeElsewhere {
        /// The script as given.
        script: &'a [u8],
        /// Why it is not WeMailIt's.
        reason: Elsewhere,
    },
}

/// Why a script is not one WeMailIt can edit.
///
/// # Extension point: rules made elsewhere
///
/// Every script that is not WeMailIt's own ends here, and **nothing more is
/// done with it yet**. How such scripts are shown, merged with WeMailIt's
/// section (the mockup's "marked section inside the active script") or
/// converted (Roundcube-style `# rule:[…]` blocks) is undecided until a real
/// SOGo/Mailcow mailbox has been looked at. When that is designed, it plugs in
/// here: a function taking `MadeElsewhere { script, .. }` plus a
/// [`SieveSection`](super::SieveSection) from
/// [`write_section_with`](super::write_section_with) (mind the precondition
/// on `SieveSection`). Until then a caller must treat such a script as
/// read-only and must not overwrite it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", content = "version", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Elsewhere {
    /// Larger than WeMailIt ever writes.
    TooLarge,
    /// Not UTF-8 (Sieve scripts are UTF-8; WeMailIt's always are).
    NotUtf8,
    /// No WeMailIt header line: made by another program or by hand.
    NotWeMailIt,
    /// A WeMailIt script in a format older than this version reads. When
    /// [`FORMAT_VERSION`] goes up, the reader must go on reading every
    /// earlier format it can (keeping that format's writer); this is only for
    /// formats it no longer can. This version knows no older format.
    OlderFormat(u32),
    /// A WeMailIt script in a newer format (a newer WeMailIt wrote it). Must
    /// not be overwritten by this version, which would lose what it cannot
    /// represent.
    NewerFormat(u32),
    /// WeMailIt's header is there, but the script is not what WeMailIt writes
    /// for its rules: edited by hand or by another program.
    Changed,
}

/// Everything WeMailIt keeps in its own script.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OurScript {
    /// The filter rules, in order.
    pub rules: Vec<Rule>,
    /// The vacation reply, when one was saved (on or off).
    pub vacation: Option<Vacation>,
}

/// Reads `script` (as stored on the server).
pub fn read_script(script: &[u8]) -> ScriptReading<'_> {
    read(script).0
}

/// Reads `script` with its vacation reply: `Some` exactly when
/// [`read_script`] gives [`ScriptReading::Ours`].
pub fn read_ours(script: &[u8]) -> Option<OurScript> {
    match read(script) {
        (ScriptReading::Ours(rules), vacation) => Some(OurScript { rules, vacation }),
        _ => None,
    }
}

/// The lines of `text` (without line breaks) with whether each is code
/// (`true`) or a line of WeMailIt's multi-line vacation text, including its
/// closing `.` (`false`). So a line of a message can never pass for a rule
/// or vacation comment line.
fn scan(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut in_text = false;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if in_text {
            out.push((line, false));
            if line == "." {
                in_text = false;
            }
        } else {
            out.push((line, true));
            in_text = starts_text(line);
        }
    }
    out
}

fn read(script: &[u8]) -> (ScriptReading<'_>, Option<Vacation>) {
    let elsewhere = |reason| (ScriptReading::MadeElsewhere { script, reason }, None);
    if script.len() > MAX_SCRIPT_BYTES {
        return elsewhere(Elsewhere::TooLarge);
    }
    let Ok(text) = std::str::from_utf8(script) else {
        return elsewhere(Elsewhere::NotUtf8);
    };
    if text.trim().is_empty() {
        return (ScriptReading::Nothing { script }, None);
    }
    let first = text.split('\n').next().unwrap_or_default();
    let first = first.strip_suffix('\r').unwrap_or(first);
    let version = match header(first) {
        None => return elsewhere(Elsewhere::NotWeMailIt),
        Some(v) if v < FORMAT_VERSION => return elsewhere(Elsewhere::OlderFormat(v)),
        Some(v) if v > VACATION_FORMAT => return elsewhere(Elsewhere::NewerFormat(v)),
        // A known header, but not exactly as written.
        Some(v) if first != header_line(v) => return elsewhere(Elsewhere::Changed),
        Some(v) => v,
    };
    let mut rules = Vec::new();
    let mut vacations = Vec::new();
    for (line, code) in scan(text) {
        if !code {
            continue;
        }
        if let Some(json) = line.strip_prefix(VACATION_PREFIX) {
            match serde_json::from_str::<Vacation>(json) {
                Ok(v) if vacations.is_empty() => vacations.push(v),
                _ => return elsewhere(Elsewhere::Changed),
            }
            continue;
        }
        let Some(json) = line.strip_prefix(RULE_PREFIX) else {
            continue;
        };
        if rules.len() >= MAX_RULES {
            return elsewhere(Elsewhere::Changed);
        }
        match serde_json::from_str::<Rule>(json) {
            Ok(rule) => rules.push(rule),
            Err(_) => return elsewhere(Elsewhere::Changed),
        }
    }
    // Format 1 never has a vacation reply; format 2 always has one.
    let vacation = vacations.pop();
    if vacation.is_some() != (version == VACATION_FORMAT) {
        return elsewhere(Elsewhere::Changed);
    }
    // The only proof that the rest of the script is WeMailIt's: writing these
    // rules (and the vacation) again, in one of the writer's shapes, gives
    // the same text. Which shape was used is recorded in the script itself
    // (the Unicode comparator's `require` and `:comparator` tags, and the
    // vacation's never-answer tests), so at most one matches. The vacation's
    // first tests (`Guards::Legacy`) are still read as WeMailIt's; the next
    // save writes the current ones.
    let options = [
        WriteOptions::default(),
        WriteOptions {
            unicode_casemap: true,
        },
    ];
    let guards: &[Guards] = if vacation.is_some() {
        &[Guards::Current, Guards::Legacy]
    } else {
        &[Guards::Current]
    };
    for options in options {
        for &shape in guards {
            if let Ok(expected) = write_script_guarded(&rules, vacation.as_ref(), options, shape) {
                if same_lines(&expected, text) {
                    return (ScriptReading::Ours(rules), vacation);
                }
            }
        }
    }
    elsewhere(Elsewhere::Changed)
}

/// The code blocks of `script` that start with a line beginning with
/// `prefix` and end with a code line `}`.
fn blocks(script: &[u8], prefix: &str) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(script) else {
        return Vec::new();
    };
    let mut blocks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for (line, code) in scan(text) {
        if code && line.starts_with(prefix) {
            current = Some(vec![line]);
            continue;
        }
        if let Some(block) = current.as_mut() {
            block.push(line);
            if code && line == "}" {
                blocks.push(block.join("\n"));
                current = None;
            }
        }
    }
    blocks
}

/// The stored Sieve text of each rule of `script`, in order, when it reads
/// as [`ScriptReading::Ours`] (empty otherwise): from the rule's
/// `# wemailit:rule` line to its closing `}`, with LF line endings. For Show
/// Sieve Code: exactly what is stored, never written again from the rules.
pub fn rule_code(script: &[u8]) -> Vec<String> {
    if !matches!(read_script(script), ScriptReading::Ours(_)) {
        return Vec::new();
    }
    blocks(script, RULE_PREFIX)
}

/// The stored Sieve text of the vacation reply of `script`, when it reads as
/// WeMailIt's and has one: from the `# wemailit:vacation` line to the
/// closing `}`, with LF line endings.
pub fn vacation_code(script: &[u8]) -> Option<String> {
    read_ours(script)?.vacation?;
    blocks(script, VACATION_PREFIX).into_iter().next()
}

/// The format version in a first line that starts with WeMailIt's header
/// prefix: `0`, or digits without a leading zero, followed by the end of the
/// line or a non-digit. `None` when the line is not WeMailIt's header.
fn header(line: &str) -> Option<u32> {
    let rest = line.strip_prefix(HEADER_PREFIX)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let digits = &rest[..end];
    if digits.is_empty() || digits.len() > 9 || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    digits.parse().ok()
}

/// Equal, treating CRLF and LF as the same line break (some tools rewrite
/// line endings; that changes nothing in the rules).
fn same_lines(expected: &str, actual: &str) -> bool {
    let a = expected
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l));
    let b = actual
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l));
    a.eq(b)
}
