//! Turning a person's search text into a query of the store's index, safely.
//!
//! The text is split into words at whitespace ([`search_terms`]). What a
//! person types is never read as query syntax on either back end:
//!
//! - **SQLite (FTS5):** each word becomes one quoted FTS5 string (`"…"`, with
//!   `"` doubled; [`SearchTerms::fts5`]), so no `OR`, `AND`, `NOT`, `NEAR`,
//!   `*`, `^`, `:` column filters, `-` or parentheses. Inside a string, the
//!   tokenizer splits the word at punctuation, so `bob@example.org` becomes the
//!   phrase `bob example org` and still finds the address.
//! - **PostgreSQL (`tsvector`):** the text is cut into tokens here, in Rust
//!   ([`tokens`]), for the stored mail ([`tsvector_text`]) and the typed words
//!   ([`SearchTerms::tsquery`]) alike, so both sides fold the same way and no
//!   database parser, dictionary or locale takes part. A token holds only
//!   letters, digits, marks and private-use characters, so the query is made
//!   of quoted lexemes and the operators written here, nothing else.
//!
//! Every word must match. The last word also matches as the start of a longer
//! word (search as you type). Words without a letter or digit (`-`, `"`,
//! `***`) cannot match anything and are dropped; text with no word left
//! searches nothing. The text is capped in characters and words
//! ([`EngineLimits`](crate::EngineLimits)); longer text is refused, never cut,
//! so a result never silently ignores part of what was typed.

use crate::error::{Error, Result};
use crate::model::MessageBody;

/// Longest text of one cached body kept for searching, in bytes. Text beyond it
/// is not searchable.
pub(crate) const MAX_SEARCH_TEXT_BYTES: usize = 64 * 1024;

/// The words of a search, checked ([`search_terms`]): never empty, each with
/// a letter or digit, control characters made spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchTerms {
    words: Vec<String>,
}

/// The words of `text` to search for, or `None` when it has no word that can
/// match.
///
/// # Errors
///
/// [`Error::InvalidConfig`] (`search.text`) when the text is longer than
/// `max_chars` characters or has more than `max_terms` words.
pub(crate) fn search_terms(
    text: &str,
    max_chars: usize,
    max_terms: usize,
) -> Result<Option<SearchTerms>> {
    if text.chars().count() > max_chars {
        return Err(Error::invalid_config(
            "search.text",
            format!("must be at most {max_chars} characters"),
        ));
    }
    let words: Vec<String> = text
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .map(|w| {
            w.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect()
        })
        .collect();
    if words.len() > max_terms {
        return Err(Error::invalid_config(
            "search.text",
            format!("must have at most {max_terms} words"),
        ));
    }
    Ok((!words.is_empty()).then_some(SearchTerms { words }))
}

/// The FTS5 query for `text` ([`search_terms`], then [`SearchTerms::fts5`]).
///
/// # Errors
///
/// As [`search_terms`].
/// A day written `YYYY-MM-DD` (white space around it ignored), as the
/// search screens send one (a mail server search's `since` and `before`, a
/// saved search's days); `None` for anything else.
pub fn parse_search_day(text: &str) -> Option<jiff::civil::Date> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    text.parse().ok()
}

/// `filters` checked and tidied for the store (design/mockups/search.html
/// D7): each text trimmed (blank: no condition), at most `max_chars`
/// characters, without control characters, the subject at most `max_words`
/// words; `after` before `before`; at most [`SEARCH_MAX_KEYWORDS`] keywords
/// of 1 to 255 bytes without control characters (an empty list is no
/// condition); at most [`SEARCH_MAX_FILTER_FOLDERS`] folders, each once.
/// The folders' owner is checked by the caller.
///
/// [`SEARCH_MAX_KEYWORDS`]: crate::model::SEARCH_MAX_KEYWORDS
/// [`SEARCH_MAX_FILTER_FOLDERS`]: crate::model::SEARCH_MAX_FILTER_FOLDERS
///
/// # Errors
///
/// [`Error::InvalidConfig`] naming the filter (`search.from`, …).
pub(crate) fn check_search_filters(
    mut filters: crate::model::SearchFilters,
    max_chars: usize,
    max_words: usize,
) -> Result<crate::model::SearchFilters> {
    use crate::model::{KeywordFilter, SEARCH_MAX_FILTER_FOLDERS, SEARCH_MAX_KEYWORDS};
    for (value, field) in [
        (&mut filters.from, "search.from"),
        (&mut filters.sent_to, "search.sent_to"),
        (&mut filters.subject, "search.subject"),
    ] {
        let Some(text) = value.take() else { continue };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if text.chars().count() > max_chars
            || text.chars().any(char::is_control)
            || (field == "search.subject" && text.split_whitespace().count() > max_words)
        {
            return Err(Error::invalid_config(
                field,
                format!(
                    "must be at most {max_chars} characters and {max_words} words, \
                     without control characters"
                ),
            ));
        }
        *value = Some(text.to_owned());
    }
    if let (Some(after), Some(before)) = (filters.after, filters.before) {
        if after >= before {
            return Err(Error::invalid_config(
                "search.after",
                "must be before `before`",
            ));
        }
    }
    if let Some(keywords) = filters.keywords.take() {
        let list = match &keywords {
            KeywordFilter::AnyOf(list) | KeywordFilter::NoneOf(list) => list,
        };
        if list.len() > SEARCH_MAX_KEYWORDS
            || list
                .iter()
                .any(|k| k.is_empty() || k.len() > 255 || k.chars().any(char::is_control))
        {
            return Err(Error::invalid_config(
                "search.keywords",
                format!(
                    "must be at most {SEARCH_MAX_KEYWORDS} keywords of 1 to 255 bytes, \
                     without control characters"
                ),
            ));
        }
        if !list.is_empty() {
            filters.keywords = Some(keywords);
        }
    }
    let mut seen = std::collections::HashSet::new();
    filters.folders.retain(|f| seen.insert(*f));
    if filters.folders.len() > SEARCH_MAX_FILTER_FOLDERS {
        return Err(Error::invalid_config(
            "search.folders",
            format!("must name at most {SEARCH_MAX_FILTER_FOLDERS} folders"),
        ));
    }
    Ok(filters)
}

#[cfg(test)]
pub(crate) fn fts_query(text: &str, max_chars: usize, max_terms: usize) -> Result<Option<String>> {
    Ok(search_terms(text, max_chars, max_terms)?.map(|t| t.fts5()))
}

impl SearchTerms {
    /// The words, as typed (control characters made spaces).
    pub(crate) fn words(&self) -> &[String] {
        &self.words
    }

    /// The FTS5 query: each word one quoted string, the last one a prefix.
    pub(crate) fn fts5(&self) -> String {
        let quote = |w: &str| format!("\"{}\"", w.replace('"', "\"\""));
        let mut query: Vec<String> = Vec::with_capacity(self.words.len());
        for (i, w) in self.words.iter().enumerate() {
            if i + 1 == self.words.len() {
                query.push(format!("{}*", quote(w)));
            } else {
                query.push(quote(w));
            }
        }
        query.join(" ")
    }

    /// The PostgreSQL `tsquery` (text form, cast to `tsquery` in SQL) for
    /// these words in rows of `accounts` (the [`account_lexeme`] of one of
    /// them), or `None` when nothing can match: no word has a token (the
    /// tokens SQLite's tokenizer drops too, such as symbols), or a token is
    /// too long to be indexed ([`MAX_LEXEME_BYTES`]), or `accounts` is empty.
    ///
    /// Each word is the phrase of its tokens (`<->`: next to each other, in
    /// order, and inside one of subject, people or body, see
    /// [`tsvector_text`]); the last token of the last word is a prefix
    /// (`:*`); the words and the account are joined with `&`. Words without
    /// a token are left out, as SQLite ignores an empty phrase.
    pub(crate) fn tsquery(&self, accounts: &[i64]) -> Option<String> {
        if accounts.is_empty() {
            return None;
        }
        let phrases: Vec<Vec<String>> = self
            .words
            .iter()
            .map(|w| tokens(w))
            .filter(|t| !t.is_empty())
            .collect();
        if phrases.is_empty() || phrases.iter().flatten().any(|t| t.len() > MAX_LEXEME_BYTES) {
            return None;
        }
        let last = phrases.len() - 1;
        let mut parts: Vec<String> = Vec::with_capacity(phrases.len() + 1);
        for (i, phrase) in phrases.iter().enumerate() {
            let n = phrase.len();
            let lexemes: Vec<String> = phrase
                .iter()
                .enumerate()
                .map(|(k, t)| {
                    let mut lexeme = quote_lexeme(t);
                    if i == last && k + 1 == n {
                        lexeme.push_str(":*");
                    }
                    lexeme
                })
                .collect();
            parts.push(format!("( {} )", lexemes.join(" <-> ")));
        }
        let accounts: Vec<String> = accounts
            .iter()
            .map(|a| quote_lexeme(&account_lexeme(*a)))
            .collect();
        parts.push(format!("( {} )", accounts.join(" | ")));
        Some(parts.join(" & "))
    }
}

/// PostgreSQL's longest lexeme, in bytes: longer tokens are not indexed (and a
/// typed word holding one matches nothing).
pub(crate) const MAX_LEXEME_BYTES: usize = 2047;

/// PostgreSQL's highest `tsvector` position; later tokens all get this one.
const MAX_POSITION: u32 = 16_383;

/// PostgreSQL keeps at most this many positions per lexeme.
const MAX_POSITIONS_PER_LEXEME: usize = 256;

/// The most bytes of one column (subject, people, body) of a stored message
/// that go into its PostgreSQL search document; the rest is cut (at a
/// character boundary) before it is tokenized, so a header of megabytes
/// (an `ENVELOPE` string can be up to the IMAP reader's 16 MiB line) costs
/// no more memory or time than this. The body is already cut at
/// [`MAX_SEARCH_TEXT_BYTES`] plus its preview, so this cuts only very long
/// subjects and address lists. SQLite's index (FTS5, written by triggers)
/// takes the whole column and has no size limit.
pub(crate) const MAX_INDEXED_COLUMN_BYTES: usize = 2 * MAX_SEARCH_TEXT_BYTES;

/// PostgreSQL refuses a `tsvector` whose lexemes and positions take more
/// than 1,048,575 bytes (`MAXSTRPOS`; "string is too long for tsvector").
/// It counts, lexeme after lexeme in order: the lexeme's bytes; then, when it
/// has positions, padding of the running total to an even number, 2 bytes
/// for the count and 2 per position (measured on PostgreSQL 18:
/// 104,857 distinct 5-byte lexemes with one position each pass, 104,858
/// fail at 1,048,580 bytes; 74,898 with three positions pass, 74,899 fail
/// at 1,048,586).
const PG_MAX_DOCUMENT_BYTES: usize = 1_048_575;

/// What one stored message's `tsvector` may take by PostgreSQL's count
/// ([`PG_MAX_DOCUMENT_BYTES`]), with a margin: tokens and positions past it
/// are not indexed.
const MAX_DOCUMENT_BYTES: usize = 1_000_000;

const _: () = assert!(MAX_DOCUMENT_BYTES + 32 * 1024 < PG_MAX_DOCUMENT_BYTES);

/// What a new lexeme of `len` bytes with one position costs at most in
/// PostgreSQL's count: its bytes, one byte of padding, the count and the
/// position.
const fn lexeme_cost(len: usize) -> usize {
    len + 1 + 2 + 2
}

/// What each further position of a lexeme costs.
const POSITION_COST: usize = 2;

/// The lexeme marking a row's account in its `tsvector`. A `#` is never part
/// of a token ([`tokens`]), so no typed word can match it.
pub(crate) fn account_lexeme(account: i64) -> String {
    format!("#{account}")
}

/// Whether `c` belongs to a token: letters, digits, private-use characters
/// (what SQLite's `unicode61` tokenizer keeps: general categories L*, N*,
/// Co), and marks after one of those.
fn token_class(c: char) -> TokenClass {
    use icu_properties::props::GeneralCategory as Gc;
    match icu_properties::CodePointMapData::<Gc>::new().get(c) {
        Gc::UppercaseLetter
        | Gc::LowercaseLetter
        | Gc::TitlecaseLetter
        | Gc::ModifierLetter
        | Gc::OtherLetter
        | Gc::DecimalNumber
        | Gc::LetterNumber
        | Gc::OtherNumber
        | Gc::PrivateUse => TokenClass::Base,
        Gc::NonspacingMark | Gc::SpacingMark | Gc::EnclosingMark => TokenClass::Mark,
        _ => TokenClass::Separator,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenClass {
    Base,
    Mark,
    Separator,
}

/// Whether `c` is a Latin letter whose accents SQLite's `remove_diacritics 2`
/// removes (Basic Latin, Latin-1, Latin Extended-A/B and Additional, IPA).
fn is_latin_base(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{00C0}'..='\u{02AF}' | '\u{1E00}'..='\u{1EFF}')
}

/// The tokens of `text` for the PostgreSQL index, in order: each character
/// lower-cased on its own (no context rules, as SQLite's), then NFD, the
/// combining marks of Latin letters dropped (accents: `é` is `e`), NFC again,
/// and the text cut at every character that is not a letter, digit, mark or
/// private-use character. `bob@example.org` gives `bob`, `example`, `org`;
/// `東京` stays one token, as in SQLite.
pub(crate) fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for_each_token(text, |token| {
        out.push(token.to_owned());
        std::ops::ControlFlow::Continue(())
    });
    out
}

/// Calls `f` with each token of `text` ([`tokens`]), in order, until it
/// returns `Break`: no list of all tokens is built. The text is folded
/// whole first, so the caller bounds its length.
fn for_each_token(text: &str, mut f: impl FnMut(&str) -> std::ops::ControlFlow<()>) {
    let lower: String = text.chars().flat_map(char::to_lowercase).collect();
    let split = icu_normalizer::DecomposingNormalizer::new_nfd().normalize(&lower);
    let mut bare = String::with_capacity(split.len());
    let mut latin = false;
    for c in split.chars() {
        match token_class(c) {
            TokenClass::Mark if latin => continue,
            TokenClass::Mark => {}
            _ => latin = is_latin_base(c),
        }
        bare.push(c);
    }
    drop(split);
    drop(lower);
    let composed = icu_normalizer::ComposingNormalizer::new_nfc().normalize(&bare);
    let mut current = String::new();
    for c in composed.chars() {
        match token_class(c) {
            TokenClass::Base => current.push(c),
            TokenClass::Mark if !current.is_empty() => current.push(c),
            _ => {
                if !current.is_empty() {
                    if f(&current).is_break() {
                        return;
                    }
                    current.clear();
                }
            }
        }
    }
    if !current.is_empty() {
        let _ = f(&current);
    }
}

/// `text` cut to at most `max` bytes, at a character boundary.
pub(crate) fn cut_at(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A lexeme quoted for `tsvector` / `tsquery` input. Tokens hold neither `'`
/// nor `\`; both are escaped all the same.
fn quote_lexeme(token: &str) -> String {
    let mut out = String::with_capacity(token.len() + 2);
    out.push('\'');
    for c in token.chars() {
        if c == '\'' || c == '\\' {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// The PostgreSQL `tsvector` (text form, cast to `tsvector` in SQL) of one
/// stored message: the tokens of each of `columns` (subject, people, body) at
/// increasing positions, one position left free between two columns (so a
/// phrase never runs from one column into the next, as in SQLite, where each
/// column is matched on its own), and the row's [`account_lexeme`].
///
/// Each column is cut to [`MAX_INDEXED_COLUMN_BYTES`] first. PostgreSQL's
/// limits apply: tokens over [`MAX_LEXEME_BYTES`] are left out, positions
/// past 16383 are all 16383 (phrases there no longer match; single words
/// still do), a lexeme keeps its first 256 positions, and once the document
/// would take [`MAX_DOCUMENT_BYTES`] by PostgreSQL's count
/// ([`PG_MAX_DOCUMENT_BYTES`]) no further lexeme or position is added (the
/// tokens before stay findable). So the cast to `tsvector` cannot fail on
/// size, whatever the message holds.
pub(crate) fn tsvector_text(columns: &[&str], account: i64) -> String {
    use std::collections::BTreeMap;
    use std::ops::ControlFlow;
    let mut lexemes: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let account_lexeme = account_lexeme(account);
    // The account lexeme (no positions) is counted from the start.
    let mut cost = account_lexeme.len() + 1;
    let mut position: u32 = 0;
    for column in columns {
        let mut full = false;
        for_each_token(cut_at(column, MAX_INDEXED_COLUMN_BYTES), |token| {
            position = (position + 1).min(MAX_POSITION);
            if token.len() > MAX_LEXEME_BYTES {
                return ControlFlow::Continue(());
            }
            if let Some(positions) = lexemes.get_mut(token) {
                if positions.len() < MAX_POSITIONS_PER_LEXEME
                    && positions.last() != Some(&position)
                    && cost + POSITION_COST <= MAX_DOCUMENT_BYTES
                {
                    cost += POSITION_COST;
                    positions.push(position);
                }
            } else if cost + lexeme_cost(token.len()) <= MAX_DOCUMENT_BYTES {
                cost += lexeme_cost(token.len());
                lexemes.insert(token.to_owned(), vec![position]);
            } else if cost + lexeme_cost(1) > MAX_DOCUMENT_BYTES {
                // Not even the shortest new lexeme fits: the document is
                // full, the rest of the text is not read.
                full = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        if full {
            break;
        }
        // The free position between two columns.
        position = (position + 1).min(MAX_POSITION);
    }
    let mut out = String::new();
    for (lexeme, positions) in &lexemes {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&quote_lexeme(lexeme));
        out.push(':');
        let list: Vec<String> = positions.iter().map(u32::to_string).collect();
        out.push_str(&list.join(","));
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&quote_lexeme(&account_lexeme));
    out
}

/// The `tsvector` text of a message whose full document could not be
/// written: its [`account_lexeme`] only (it is still listed, by nothing
/// but its account).
pub(crate) fn account_only_tsvector(account: i64) -> String {
    quote_lexeme(&account_lexeme(account))
}

/// PostgreSQL's count of a `tsvector` text written by [`tsvector_text`]
/// ([`PG_MAX_DOCUMENT_BYTES`]), exactly as `tsvector_in` adds it up (lexemes
/// in its sorted order, which for the quoted lexemes written here is byte
/// order). Tests.
#[cfg(test)]
pub(crate) fn pg_document_bytes(doc: &str) -> usize {
    let mut entries: Vec<(&str, Option<&str>)> = doc
        .split(' ')
        .map(|entry| match entry.rfind("':") {
            Some(at) => (&entry[1..at], Some(&entry[at + 2..])),
            None => (&entry[1..entry.len() - 1], None),
        })
        .collect();
    entries.sort_unstable();
    let mut total = 0usize;
    for (lexeme, positions) in entries {
        total += lexeme.len();
        if let Some(positions) = positions {
            total += total % 2;
            total += 2 + 2 * positions.split(',').count();
        }
    }
    total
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

    fn pg(text: &str) -> Option<String> {
        search_terms(text, 200, 10)
            .unwrap()
            .and_then(|t| t.tsquery(&[1]))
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
    fn tokens_fold_case_and_latin_accents_and_split_at_punctuation() {
        assert_eq!(tokens("bob@Example.ORG"), ["bob", "example", "org"]);
        assert_eq!(tokens("Grüße aus München"), ["gruße", "aus", "munchen"]);
        assert_eq!(tokens("Café Crème"), ["cafe", "creme"]);
        // Already decomposed input folds the same way.
        assert_eq!(tokens("Cafe\u{0301}"), ["cafe"]);
        assert_eq!(tokens("ΔΕΛΤΑ"), ["δελτα"]);
        // No final-sigma rule: each letter on its own, as SQLite folds.
        assert_eq!(tokens("ΟΔΟΣ"), ["οδοσ"]);
        // Accents of other alphabets stay (SQLite removes Latin ones only).
        assert_eq!(tokens("ά"), ["ά"]);
        assert_eq!(tokens("й"), ["й"]);
        // CJK runs are one token; symbols separate.
        assert_eq!(tokens("東京 Meeting"), ["東京", "meeting"]);
        assert_eq!(tokens("\u{24B6}\u{24B7} x"), ["x"]);
        assert_eq!(tokens("- \" *** ( ) :"), Vec::<String>::new());
        assert_eq!(tokens("a\u{0}b"), ["a", "b"]);
        assert_eq!(tokens("'; DROP\\"), ["drop"]);
    }

    #[test]
    fn tsqueries_are_phrases_of_quoted_tokens() {
        assert_eq!(pg("hello"), Some("( 'hello':* ) & ( '#1' )".into()));
        assert_eq!(
            pg("bob@example.org quart"),
            Some("( 'bob' <-> 'example' <-> 'org' ) & ( 'quart':* ) & ( '#1' )".into())
        );
        // Operators typed are words; punctuation only separates tokens.
        assert_eq!(
            pg("a | b & !c <-> d:* 'e' \\f"),
            Some("( 'a' ) & ( 'b' ) & ( 'c' ) & ( 'd' ) & ( 'e' ) & ( 'f':* ) & ( '#1' )".into())
        );
        // A word with no token is left out; none left matches nothing.
        assert_eq!(
            pg("\u{24B6} harbour"),
            Some("( 'harbour':* ) & ( '#1' )".into())
        );
        assert_eq!(pg("\u{24B6}"), None);
        assert_eq!(
            search_terms("x", 200, 10)
                .unwrap()
                .unwrap()
                .tsquery(&[3, 40]),
            Some("( 'x':* ) & ( '#3' | '#40' )".into())
        );
        assert_eq!(
            search_terms("x", 200, 10).unwrap().unwrap().tsquery(&[]),
            None
        );
        // A token PostgreSQL cannot index matches nothing.
        let long = "a".repeat(MAX_LEXEME_BYTES + 1);
        assert_eq!(
            search_terms(&long, 4000, 10)
                .unwrap()
                .unwrap()
                .tsquery(&[1]),
            None
        );
    }

    #[test]
    fn tsvectors_keep_columns_apart() {
        assert_eq!(
            tsvector_text(&["Re: Hi", "Ada ada@x.org", "hi there"], 7),
            "'ada':4,5 'hi':2,9 'org':7 're':1 'there':10 'x':6 '#7'"
        );
        assert_eq!(tsvector_text(&["", "", ""], 1), "'#1'");
        // Overlong tokens are left out; positions stop at 16383.
        let long = "b".repeat(MAX_LEXEME_BYTES + 1);
        assert_eq!(tsvector_text(&[&long, "", ""], 1), "'#1'");
        let many = "w ".repeat(20_000);
        let doc = tsvector_text(&["", "", &many], 1);
        assert!(doc.starts_with("'w':3,4,5"), "{doc}");
        assert_eq!(doc.matches(',').count(), MAX_POSITIONS_PER_LEXEME - 1);
        let spread = (0..17_000).fold(String::new(), |mut s, i| {
            use std::fmt::Write as _;
            let _ = write!(s, "t{i} ");
            s
        });
        let doc = tsvector_text(&["", "", &spread], 1);
        assert!(doc.contains("'t16999':16383"), "positions are capped");
    }

    /// Distinct four-letter words (`aaaa`, `aaab`, …) from number `from` on.
    fn distinct_words(from: usize, n: usize) -> String {
        let mut out = String::with_capacity(n * 5);
        for i in from..from + n {
            let mut k = i;
            for _ in 0..4 {
                out.push(char::from(b'a' + u8::try_from(k % 26).unwrap()));
                k /= 26;
            }
            out.push(' ');
        }
        out
    }

    #[test]
    fn each_column_is_cut_before_it_is_tokenized() {
        assert_eq!(cut_at("abc", 10), "abc");
        assert_eq!(cut_at("aé", 2), "a", "at a character boundary");
        // A 16 MiB subject (an ENVELOPE string at the IMAP reader's line
        // limit) is read only to MAX_INDEXED_COLUMN_BYTES.
        let huge = format!("harbour {}", "x".repeat(16 * 1024 * 1024));
        let started = std::time::Instant::now();
        let doc = tsvector_text(&[&huge, "", "tide"], 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(doc.starts_with("'harbour':1 'tide':"), "{doc:.60}");
        // A word past the cut is not indexed.
        let late = format!("{}tail", "z ".repeat(MAX_INDEXED_COLUMN_BYTES / 2));
        assert!(!tsvector_text(&[&late, "", ""], 1).contains("'tail'"));
        let early = format!("{}tail", "z ".repeat(MAX_INDEXED_COLUMN_BYTES / 2 - 4));
        assert!(tsvector_text(&[&early, "", ""], 1).contains("'tail'"));
    }

    #[test]
    fn tsvectors_stay_within_postgres_document_limit() {
        // The three columns at their cut, all distinct short words.
        let column = |n: usize| distinct_words(n * 30_000, 30_000);
        let (a, b, c) = (column(0), column(1), column(2));
        let doc = tsvector_text(&[&a, &b, &c], 1);
        let bytes = pg_document_bytes(&doc);
        assert!(bytes <= MAX_DOCUMENT_BYTES, "{bytes}");
        assert!(doc.contains("'aaaa':1 "), "the first word is kept");
        // More text than the budget (more columns than a message has): the
        // document stops at the budget, its first words kept.
        let columns: Vec<String> = (0..8).map(column).collect();
        let refs: Vec<&str> = columns.iter().map(String::as_str).collect();
        let doc = tsvector_text(&refs, 1);
        let bytes = pg_document_bytes(&doc);
        assert!(bytes <= MAX_DOCUMENT_BYTES, "{bytes}");
        // Counted with a byte of padding for every lexeme, which even
        // four-byte lexemes do not need: 8 of the 9 bytes counted are used.
        assert!(bytes > MAX_DOCUMENT_BYTES / 9 * 8 - 64, "filled: {bytes}");
        assert!(doc.contains("'aaaa':1 "));
        assert!(doc.ends_with(" '#1'"));
        // Repeated places count too: `#1`, then `w`, a byte of padding, the
        // count and 256 places.
        let doc = tsvector_text(&["", "", &"w ".repeat(300)], 1);
        assert_eq!(pg_document_bytes(&doc), 2 + 1 + 1 + 2 + 2 * 256);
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
