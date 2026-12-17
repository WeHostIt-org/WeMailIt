//! U+0000 in text from outside (mail, IMAP, calendars, contacts) made
//! storable.
//!
//! PostgreSQL cannot keep U+0000 in text, so `wemailit-sql` refuses text
//! holding it on both back ends. A message, card or event from outside may
//! carry one (an encoded word `=?UTF-8?B?QQBC?=`, a body, a literal), and a
//! refused write would fail its whole sync batch on every later sync too.
//! The engine therefore replaces it with U+FFFD (as the HTML tokenizer and
//! [`crate::frame_document`] do) where such text enters, and the store does
//! it once more for the text of new messages and cached bodies, so a
//! missed entry point cannot block a sync.
//!
//! (Not `nul.rs`: Windows reserves that name, and Git for Windows cannot
//! add such a file.)

use std::borrow::Cow;

/// What U+0000 becomes.
pub(crate) const REPLACEMENT: &str = "\u{FFFD}";

/// `text` with every U+0000 replaced by U+FFFD (unchanged, without copying,
/// when it has none).
pub(crate) fn clean(text: String) -> String {
    if text.contains('\0') {
        text.replace('\0', REPLACEMENT)
    } else {
        text
    }
}

/// As [`clean`], for borrowed text.
pub(crate) fn clean_str(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', REPLACEMENT))
    } else {
        Cow::Borrowed(text)
    }
}

/// As [`clean`], in place.
pub(crate) fn clean_in_place(text: &mut String) {
    if text.contains('\0') {
        *text = text.replace('\0', REPLACEMENT);
    }
}

/// JSON text `json` with every U+0000 in its strings (and keys) replaced by
/// U+FFFD: serialised JSON never holds a raw U+0000, but writes it as the
/// escape `\u0000`, which PostgreSQL keeps in a text column and then refuses
/// when the text is read as `jsonb` ("unsupported Unicode escape sequence"),
/// failing every query that does so for the row. Unchanged, without
/// copying, when there is none; JSON that does not parse is returned as is
/// (the store only writes JSON it serialised itself).
pub(crate) fn clean_json(json: &str) -> Cow<'_, str> {
    if !has_nul_escape(json) {
        return Cow::Borrowed(json);
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Cow::Borrowed(json);
    };
    clean_value(&mut value);
    Cow::Owned(value.to_string())
}

/// Whether `json` holds the escape `\u0000` (not a `\\` followed by
/// `u0000`, which is a backslash and the letters).
fn has_nul_escape(json: &str) -> bool {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes[i + 1..].starts_with(b"u0000") {
                return true;
            }
            // Skips the escaped character, so `\\` is passed as a whole.
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

fn clean_value(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(s) => clean_in_place(s),
        Value::Array(items) => items.iter_mut().for_each(clean_value),
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (key, mut v) in entries {
                clean_value(&mut v);
                map.insert(clean(key), v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security review: a `\u0000` escape in stored JSON is cleaned, a
    /// backslash before the letters `u0000` is not.
    #[test]
    fn json_nul_escapes_are_replaced() {
        let json =
            serde_json::to_string(&serde_json::json!({"a\0": ["x\0y", 1, {"k": "\0"}]})).unwrap();
        assert!(json.contains("\\u0000"), "{json}");
        let clean = clean_json(&json);
        assert!(!clean.contains("\\u0000"), "{clean}");
        let back: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(
            back,
            serde_json::json!({"a\u{FFFD}": ["x\u{FFFD}y", 1, {"k": "\u{FFFD}"}]})
        );
        let literal = serde_json::to_string(&["a\\u0000"]).unwrap();
        assert!(
            matches!(clean_json(&literal), Cow::Borrowed(_)),
            "{literal}"
        );
        assert!(matches!(clean_json("[\"plain\"]"), Cow::Borrowed(_)));
    }

    #[test]
    fn replaces_only_nul() {
        assert_eq!(clean("A\0B\0".into()), "A\u{FFFD}B\u{FFFD}");
        assert_eq!(clean("plain".into()), "plain");
        assert!(matches!(clean_str("plain"), Cow::Borrowed("plain")));
        assert_eq!(clean_str("\0"), "\u{FFFD}");
        let mut s = String::from("x\0");
        clean_in_place(&mut s);
        assert_eq!(s, format!("x{REPLACEMENT}"));
    }
}
