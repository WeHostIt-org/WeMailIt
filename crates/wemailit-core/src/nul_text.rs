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

#[cfg(test)]
mod tests {
    use super::*;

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
