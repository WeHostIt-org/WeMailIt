//! Safe file names for attachments that are saved.
//!
//! The file name in a message is the sender's, so it is untrusted. Both
//! front-ends offer an attachment for saving only under [`safe_filename`]: the
//! server in its `Content-Disposition` header
//! (`crates/wemailit-server/src/api/download.rs`), the desktop app as the name
//! its Save dialog suggests (`apps/desktop/src-tauri/src/commands/attachments.rs`).
//! The web client's `safeFileName` (`web/src/mail/saveFile.ts`) does exactly the
//! same; all of them are tested against `api/file-name-vectors.json`.
//!
//! The rules: control and invisible formatting characters, path separators and
//! characters Windows refuses become `_`; runs of whitespace become one space;
//! leading and trailing dots and spaces are removed; a Windows device name
//! (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with any
//! extension, any case) gets a `_` in front; it is at most
//! [`MAX_FILENAME_CHARS`] characters (keeping a short extension), trimmed again
//! after shortening; an empty result is [`FALLBACK_FILENAME`].

/// Longest file name, in characters.
pub const MAX_FILENAME_CHARS: usize = 120;

/// Longest extension kept when a file name is shortened, in characters.
pub(crate) const MAX_EXTENSION_CHARS: usize = 16;

/// The file name used when a message gives none (or nothing usable).
pub const FALLBACK_FILENAME: &str = "attachment";

/// Characters a file name never contains: Unicode format characters that change
/// how a name is displayed (bidirectional controls can disguise an extension),
/// hide in it (zero-width, tag, filler, variation selector and combining
/// grapheme joiner characters) or break it into lines. The web client's
/// `safeFileName` uses the same set.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Whitespace as both sanitisers see it (after control and invisible characters
/// were replaced): Unicode `White_Space`.
fn is_space(c: char) -> bool {
    c.is_whitespace()
}

/// Characters Windows refuses in a file name (besides control characters).
pub fn is_refused_by_windows(c: char) -> bool {
    matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// Windows device names, which name a device whatever the extension (the
/// superscript-digit ports and the console names included).
pub const RESERVED_NAMES: [&str; 30] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{00B9}",
    "COM\u{00B2}",
    "COM\u{00B3}",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{00B9}",
    "LPT\u{00B2}",
    "LPT\u{00B3}",
    "CONIN$",
    "CONOUT$",
];

/// Whether `name` (or its part before the first dot, trailing spaces removed)
/// is a Windows device name, in any case.
pub fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem))
}

fn trim_name(name: &str) -> &str {
    name.trim_matches(|c: char| c == '.' || is_space(c))
}

/// A file name that is safe to offer for saving (see the module docs).
pub fn safe_filename(raw: Option<&str>) -> String {
    let mut cleaned = String::new();
    let mut in_space = false;
    for c in raw.unwrap_or_default().chars() {
        let c = if c.is_control() || is_invisible(c) || is_refused_by_windows(c) {
            '_'
        } else {
            c
        };
        if is_space(c) {
            if !in_space {
                cleaned.push(' ');
            }
            in_space = true;
        } else {
            cleaned.push(c);
            in_space = false;
        }
    }
    let trimmed = trim_name(&cleaned);
    let named = if is_reserved_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    let name = trim_name(&shorten(&named)).to_owned();
    if name.chars().all(|c| c == '_') {
        FALLBACK_FILENAME.to_owned()
    } else {
        name
    }
}

/// At most [`MAX_FILENAME_CHARS`] characters, keeping a short extension.
fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_FILENAME_CHARS {
        return name.to_owned();
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.is_empty() && e.chars().count() <= MAX_EXTENSION_CHARS);
    match extension {
        Some(ext) => {
            let room = MAX_FILENAME_CHARS - ext.chars().count() - 1;
            let stem: String = name.chars().take(room).collect();
            format!(
                "{}.{ext}",
                stem.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            )
        }
        None => name.chars().take(MAX_FILENAME_CHARS).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases the server's and the web client's tests use too.
    #[test]
    fn file_names_are_sanitised_as_the_shared_vectors_say() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../api/file-name-vectors.json")).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() > 50);
        let mut wrong = Vec::new();
        for case in cases {
            let raw = case[0].as_str();
            let expected = case[1].as_str().unwrap();
            let got = safe_filename(raw);
            if got != expected {
                wrong.push(format!("{raw:?}: {got:?}, expected {expected:?}"));
            }
            assert!(got.chars().count() <= MAX_FILENAME_CHARS, "{got:?}");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn reserved_names_are_recognised_with_any_extension_and_case() {
        for name in [
            "CON",
            "con.txt",
            "Nul.tar.gz",
            "COM1 .x",
            "lpt\u{00B9}",
            "CONOUT$",
        ] {
            assert!(is_reserved_name(name), "{name}");
        }
        for name in ["CONSOLE", "COM10", "xCON", "a.CON", ""] {
            assert!(!is_reserved_name(name), "{name}");
        }
    }
}
