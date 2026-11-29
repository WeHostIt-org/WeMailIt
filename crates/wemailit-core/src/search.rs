//! Turning a person's search text into an FTS5 query, safely.
//!
//! The text is split into words at whitespace. Each word becomes one quoted FTS5
//! string (`"…"`, with `"` doubled), so nothing a person types is ever read as
//! query syntax: no `OR`, `AND`, `NOT`, `NEAR`, `*`, `^`, `:` column filters,
//! `-` or parentheses. Inside a string, the tokenizer splits the word at
//! punctuation, so `bob@example.org` becomes the phrase `bob example org` and
//! still finds the address. The words are joined with spaces: every word must
//! match. The last word gets `*` after its closing quote, so it also matches as
//! the start of a longer word (search as you type).
//!
//! Words without a letter or digit (`-`, `"`, `***`) cannot match anything and
//! are dropped; text with no word left searches nothing. The text is capped in
//! characters and words ([`EngineLimits`](crate::EngineLimits)); longer text is
//! refused, never cut, so a result never silently ignores part of what was typed.

use crate::error::{Error, Result};
use crate::model::MessageBody;

/// Longest text of one cached body kept for searching, in bytes. Text beyond it
/// is not searchable.
pub(crate) const MAX_SEARCH_TEXT_BYTES: usize = 64 * 1024;

/// The FTS5 query for `text`, or `None` when it has no word that can match.
///
/// # Errors
///
/// [`Error::InvalidConfig`] (`search.text`) when the text is longer than
/// `max_chars` characters or has more than `max_terms` words.
pub(crate) fn fts_query(text: &str, max_chars: usize, max_terms: usize) -> Result<Option<String>> {
    if text.chars().count() > max_chars {
        return Err(Error::invalid_config(
            "search.text",
            format!("must be at most {max_chars} characters"),
        ));
    }
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .collect();
    if words.len() > max_terms {
        return Err(Error::invalid_config(
            "search.text",
            format!("must have at most {max_terms} words"),
        ));
    }
    let Some((last, rest)) = words.split_last() else {
        return Ok(None);
    };
    let quote = |w: &str| {
        let clean: String = w
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        format!("\"{}\"", clean.replace('"', "\"\""))
    };
    let mut query: Vec<String> = rest.iter().map(|w| quote(w)).collect();
    query.push(format!("{}*", quote(last)));
    Ok(Some(query.join(" ")))
}

/// The text of a parsed body to keep for searching: the plain text (converted
/// from HTML for HTML-only messages), at most [`MAX_SEARCH_TEXT_BYTES`], cut at
/// a character boundary, U+0000 made U+FFFD ([`crate::nul_text`]). Empty when the
/// message has no text.
pub(crate) fn body_text(body: &MessageBody) -> String {
    let cut = |text: &str| {
        let mut end = text.len().min(MAX_SEARCH_TEXT_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_owned()
    };
    // Cut, cleaned (U+FFFD is longer than U+0000), and cut again.
    let text = crate::nul_text::clean(cut(body.text.as_deref().unwrap_or_default()));
    if text.len() <= MAX_SEARCH_TEXT_BYTES {
        text
    } else {
        cut(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MessageId;

    fn q(text: &str) -> Option<String> {
        fts_query(text, 200, 10).unwrap()
    }

    #[test]
    fn words_are_quoted_and_the_last_is_a_prefix() {
        assert_eq!(q("hello"), Some("\"hello\"*".into()));
        assert_eq!(
            q("  quarterly   numbers "),
            Some("\"quarterly\" \"numbers\"*".into())
        );
        assert_eq!(q("bob@example.org"), Some("\"bob@example.org\"*".into()));
    }

    #[test]
    fn query_syntax_is_text() {
        assert_eq!(
            q("a OR b NEAR(c d) -e f* ^g h:i"),
            Some("\"a\" \"OR\" \"b\" \"NEAR(c\" \"d)\" \"-e\" \"f*\" \"^g\" \"h:i\"*".into())
        );
        assert_eq!(q("say \"hi\""), Some("\"say\" \"\"\"hi\"\"\"*".into()));
        // Words without letters or digits are dropped.
        assert_eq!(q("- \" *** ( ) :"), None);
        assert_eq!(q(""), None);
        assert_eq!(q("   "), None);
        // Control characters never reach the query.
        assert_eq!(q("a\u{0}b"), Some("\"a b\"*".into()));
    }

    #[test]
    fn non_ascii_words_are_kept() {
        assert_eq!(q("Müller Straße"), Some("\"Müller\" \"Straße\"*".into()));
        assert_eq!(q("東京"), Some("\"東京\"*".into()));
    }

    #[test]
    fn long_text_and_many_words_are_refused() {
        assert!(fts_query(&"a".repeat(201), 200, 10).is_err());
        assert!(fts_query(&"a".repeat(200), 200, 10).is_ok());
        assert!(fts_query(&"ä".repeat(200), 200, 10).is_ok());
        assert!(fts_query(&"a ".repeat(11), 200, 10).is_err());
        assert!(fts_query(&"a ".repeat(10), 200, 10).is_ok());
        // Dropped words do not count.
        assert!(fts_query(&format!("{} a", "- ".repeat(20)), 200, 10).is_ok());
        let err = fts_query(&"a".repeat(201), 200, 10).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidConfig {
                field: "search.text",
                ..
            }
        ));
    }

    #[test]
    fn body_text_is_bounded_at_a_character_boundary() {
        let body = |text: Option<String>| MessageBody {
            message_id: MessageId(1),
            text,
            html: None,
            attachments: Vec::new(),
        };
        assert_eq!(body_text(&body(None)), "");
        assert_eq!(body_text(&body(Some("hi".into()))), "hi");
        let long = format!("a{}", "é".repeat(MAX_SEARCH_TEXT_BYTES));
        let cut = body_text(&body(Some(long)));
        assert!(cut.len() <= MAX_SEARCH_TEXT_BYTES);
        assert!(cut.len() >= MAX_SEARCH_TEXT_BYTES - 1);
    }
}
