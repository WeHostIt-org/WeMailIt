//! Rewrites SQLite-style placeholders (`?` and `?N`) to PostgreSQL's `$N`.
//!
//! Store SQL is written once, with SQLite placeholders. On PostgreSQL every
//! statement passes through [`to_dollar`] before it is prepared. The lexer
//! understands just enough SQL to find placeholders safely:
//!
//! - `'…'` strings (with `''`), `E'…'` strings (with backslash escapes as
//!   well), `"…"` quoted identifiers (with `""`) and `$tag$…$tag$`
//!   dollar-quoted strings are copied untouched;
//! - a string continued on the next line (`'a'` newline `'b'`, which
//!   PostgreSQL joins into one literal) keeps the first part's escape rules,
//!   as PostgreSQL's lexer does (`E'a'` newline `'\''` is one `E` string);
//! - `-- …` line comments (ended by `\n` or `\r`, as PostgreSQL ends them)
//!   and `/* … */` block comments (nested, as PostgreSQL reads them) are
//!   copied untouched;
//! - a `$` inside an identifier (`a$b`) is part of the identifier.
//!
//! Standard strings are lexed with `standard_conforming_strings = on` (a
//! backslash is an ordinary character); every PostgreSQL connection of this
//! crate sets that at connect and checks it.
//!
//! It refuses, rather than guesses:
//!
//! - mixing bare `?` and numbered `?N` in one statement;
//! - a gap in the numbers (`?1` and `?3` without `?2`), which SQLite accepts
//!   and PostgreSQL cannot type;
//! - SQL that already has `$N` placeholders;
//! - `??`, `?|` (but not `?||`, concatenation) and `?&`, which are
//!   PostgreSQL's jsonb key operators and never placeholders;
//! - a `?` right after an operand (a literal, a quoted identifier, `)` or
//!   `]`), which can only be the jsonb `?` operator;
//! - `?0` and numbers above 65535 (PostgreSQL's parameter limit);
//! - strings, identifiers and comments that are not closed.
//!
//! A jsonb `?` written after a bare word (`col ? 'k'`) cannot be told from a
//! placeholder after a keyword (`LIMIT ?`); it becomes `col $1 'k'`, which
//! PostgreSQL then rejects as a syntax error. Store SQL does not use the
//! jsonb `?` operators (SQLite has no such thing); use `jsonb_exists()` if
//! PostgreSQL-only SQL ever needs one. The same holds for the geometric and
//! jsonpath operators containing `?` (`?-`, `?#`, `?-|`, `?||`, `@?`): every
//! form ends as a PostgreSQL syntax error or a parameter-count mismatch, so
//! they fail closed. A vertical tab counts as whitespace, as in PostgreSQL.
//!
//! In debug builds the SQLite back end runs every statement through
//! [`to_dollar`] as well, so the SQLite tests already catch SQL that would
//! fail here on PostgreSQL.

use std::fmt;

/// SQL rewritten for PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    /// The statement with `$N` placeholders.
    pub sql: String,
    /// How many parameters it takes (the highest `N`).
    pub params: usize,
}

/// Why a statement could not be rewritten. Offsets are byte offsets into the
/// SQL text (program text, never data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteError {
    /// Both `?` and `?N` appear in one statement.
    MixedStyles,
    /// The statement already uses `$N` placeholders.
    DollarPlaceholder {
        /// Where.
        at: usize,
    },
    /// `??`, `?|` or `?&`: a jsonb operator, not a placeholder.
    JsonbOperator {
        /// Where.
        at: usize,
    },
    /// A `?` right after an operand, which can only be an operator.
    OperatorPosition {
        /// Where.
        at: usize,
    },
    /// `?0`, or a number above 65535.
    BadNumber {
        /// Where.
        at: usize,
    },
    /// Numbered placeholders skip a number (`?1` and `?3` without `?2`).
    MissingNumber {
        /// The first number that is not used.
        number: usize,
    },
    /// A string, quoted identifier, dollar quote or block comment that is not
    /// closed.
    Unterminated {
        /// What was left open.
        what: &'static str,
        /// Where it starts.
        at: usize,
    },
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MixedStyles => f.write_str("the statement mixes `?` and `?N` placeholders"),
            Self::DollarPlaceholder { at } => {
                write!(
                    f,
                    "the statement already has a `$N` placeholder (byte {at})"
                )
            }
            Self::JsonbOperator { at } => {
                write!(
                    f,
                    "`??`, `?|` or `?&` at byte {at} is a jsonb operator, not a placeholder"
                )
            }
            Self::OperatorPosition { at } => {
                write!(
                    f,
                    "`?` at byte {at} follows an operand, so it is not a placeholder"
                )
            }
            Self::BadNumber { at } => write!(f, "bad placeholder number at byte {at}"),
            Self::MissingNumber { number } => write!(
                f,
                "placeholder ?{number} is never used, but higher numbers are"
            ),
            Self::Unterminated { what, at } => {
                write!(f, "{what} starting at byte {at} is not closed")
            }
        }
    }
}

impl std::error::Error for RewriteError {}

/// What came before the current position, ignoring whitespace and comments.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prev {
    /// The start, an operator or punctuation: a placeholder may follow.
    Open,
    /// A bare word (keyword or identifier): a placeholder may follow
    /// (`LIMIT ?`, `THEN ?`).
    Word,
    /// A literal, quoted identifier, placeholder, `)` or `]`: a `?` here is an
    /// operator.
    Operand,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Skips a `'…'` string starting at `start` (the quote). `backslash` makes
/// `\x` an escape too (`E'…'`). A continuation on a following line (see
/// [`continuation`]) is part of the same string, with the same escape rules.
/// Returns the index after the last closing quote.
fn skip_string(b: &[u8], start: usize, backslash: bool) -> Result<usize, RewriteError> {
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' if backslash => i += 2,
            b'\'' if b.get(i + 1) == Some(&b'\'') => i += 2,
            b'\'' => match continuation(b, i + 1) {
                Some(quote) => i = quote + 1,
                None => return Ok(i + 1),
            },
            _ => i += 1,
        }
    }
    Err(RewriteError::Unterminated {
        what: "a string",
        at: start,
    })
}

/// PostgreSQL's `quotecontinue` (scan.l): after a string ending at `from`,
/// horizontal space and `--` comments, then a newline, then any whitespace
/// or `--` comments ended by a newline, then a quote. Returns the index of
/// that quote.
fn continuation(b: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    let skip_comment = |i: usize| -> Option<usize> {
        if b.get(i) == Some(&b'-') && b.get(i + 1) == Some(&b'-') {
            Some(
                b[i..]
                    .iter()
                    .position(|&c| c == b'\n' || c == b'\r')
                    .map_or(b.len(), |p| p + i),
            )
        } else {
            None
        }
    };
    // Horizontal whitespace and comments.
    loop {
        match b.get(i) {
            Some(b' ' | b'\t' | b'\x0c') => i += 1,
            Some(b'-') => i = skip_comment(i)?,
            _ => break,
        }
    }
    // The newline.
    if !matches!(b.get(i), Some(b'\n' | b'\r')) {
        return None;
    }
    // Any whitespace, and comments followed by a newline.
    loop {
        match b.get(i) {
            Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'\x0b') => i += 1,
            Some(b'-') => {
                i = skip_comment(i)?;
                if !matches!(b.get(i), Some(b'\n' | b'\r')) {
                    return None;
                }
            }
            Some(b'\'') => return Some(i),
            _ => return None,
        }
    }
}

/// After a `--` comment starting at `start`: PostgreSQL ends it at `\n` or
/// `\r` (SQLite at `\n` only; store SQL must not rely on the difference).
fn line_comment_end(b: &[u8], start: usize) -> usize {
    b[start..]
        .iter()
        .position(|&c| c == b'\n' || c == b'\r')
        .map_or(b.len(), |p| p + start + 1)
}

fn is_space(c: u8) -> bool {
    c.is_ascii_whitespace() || c == b'\x0b'
}

fn skip_quoted_ident(b: &[u8], start: usize) -> Result<usize, RewriteError> {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'"' {
            if b.get(i + 1) == Some(&b'"') {
                i += 2;
                continue;
            }
            return Ok(i + 1);
        }
        i += 1;
    }
    Err(RewriteError::Unterminated {
        what: "a quoted identifier",
        at: start,
    })
}

fn skip_block_comment(b: &[u8], start: usize) -> Result<usize, RewriteError> {
    let mut depth = 0usize;
    let mut i = start;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return Ok(i);
            }
        } else {
            i += 1;
        }
    }
    Err(RewriteError::Unterminated {
        what: "a block comment",
        at: start,
    })
}

/// If a dollar-quote tag (`$$` or `$tag$`) starts at `start`, returns its
/// length.
fn dollar_tag(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if b.get(i) == Some(&b'$') {
        return Some(2);
    }
    if !b.get(i).copied().is_some_and(is_ident_start) {
        return None;
    }
    while let Some(&c) = b.get(i) {
        if c == b'$' {
            return Some(i + 1 - start);
        }
        if !(c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80) {
            return None;
        }
        i += 1;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Rewrites `?` / `?N` placeholders to `$N`. See the module documentation for
/// what is refused.
///
/// # Errors
///
/// [`RewriteError`] for SQL the lexer refuses.
pub fn to_dollar(sql: &str) -> Result<Rewritten, RewriteError> {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let mut copied = 0usize;
    let mut i = 0usize;
    let mut prev = Prev::Open;
    let mut counter = Counter::default();

    while i < b.len() {
        let c = b[i];
        match c {
            b'\'' => {
                i = skip_string(b, i, false)?;
                prev = Prev::Operand;
            }
            b'"' => {
                i = skip_quoted_ident(b, i)?;
                prev = Prev::Operand;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => i = line_comment_end(b, i),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = skip_block_comment(b, i)?;
            }
            b'$' => {
                if b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    return Err(RewriteError::DollarPlaceholder { at: i });
                }
                if let Some(len) = dollar_tag(b, i) {
                    let tag = &b[i..i + len];
                    let end = find(b, tag, i + len).ok_or(RewriteError::Unterminated {
                        what: "a dollar-quoted string",
                        at: i,
                    })?;
                    i = end + len;
                    prev = Prev::Operand;
                } else {
                    i += 1;
                    prev = Prev::Open;
                }
            }
            b'?' => {
                if prev == Prev::Operand && !is_jsonb_operator(b, i) {
                    return Err(RewriteError::OperatorPosition { at: i });
                }
                let (end, n) = counter.placeholder(sql, i)?;
                out.push_str(&sql[copied..i]);
                out.push('$');
                out.push_str(&n.to_string());
                i = end;
                copied = i;
                prev = Prev::Operand;
            }
            b')' | b']' => {
                i += 1;
                prev = Prev::Operand;
            }
            c if is_space(c) => i += 1,
            c if c.is_ascii_digit() => {
                // A number (digits, a point, an exponent): an operand.
                while b
                    .get(i)
                    .is_some_and(|d| d.is_ascii_alphanumeric() || *d == b'.' || *d == b'_')
                {
                    i += 1;
                }
                prev = Prev::Operand;
            }
            c if is_ident_start(c) => {
                let start = i;
                while b.get(i).copied().is_some_and(is_ident_char) {
                    i += 1;
                }
                if i - start == 1 && matches!(c, b'E' | b'e') && b.get(i) == Some(&b'\'') {
                    i = skip_string(b, i, true)?;
                    prev = Prev::Operand;
                } else {
                    prev = Prev::Word;
                }
            }
            _ => {
                i += 1;
                prev = Prev::Open;
            }
        }
    }

    if let Some(number) = counter.missing() {
        return Err(RewriteError::MissingNumber { number });
    }
    if counter.max == 0 {
        return Ok(Rewritten {
            sql: sql.to_owned(),
            params: 0,
        });
    }
    out.push_str(&sql[copied..]);
    Ok(Rewritten {
        sql: out,
        params: counter.max,
    })
}

/// `??`, `?|` (not `?||`) or `?&` at `i`.
fn is_jsonb_operator(b: &[u8], i: usize) -> bool {
    match b.get(i + 1) {
        Some(b'?' | b'&') => true,
        Some(b'|') => b.get(i + 2) != Some(&b'|'),
        _ => false,
    }
}

/// Placeholder numbering within one statement.
#[derive(Default)]
struct Counter {
    bare: usize,
    numbered: bool,
    max: usize,
    /// Which numbers `?N` used (index N - 1).
    used: Vec<bool>,
}

impl Counter {
    /// The first number below the highest that no `?N` used.
    fn missing(&self) -> Option<usize> {
        if !self.numbered {
            return None;
        }
        self.used.iter().position(|u| !u).map(|k| k + 1)
    }

    /// Reads the placeholder at `i` (a `?`); returns where it ends and its
    /// number.
    fn placeholder(&mut self, sql: &str, i: usize) -> Result<(usize, usize), RewriteError> {
        let b = sql.as_bytes();
        if is_jsonb_operator(b, i) {
            return Err(RewriteError::JsonbOperator { at: i });
        }
        let end = b[i + 1..]
            .iter()
            .position(|d| !d.is_ascii_digit())
            .map_or(b.len(), |p| p + i + 1);
        let n = if end > i + 1 {
            let n: usize = sql[i + 1..end]
                .parse()
                .map_err(|_| RewriteError::BadNumber { at: i })?;
            if n == 0 || n > 65_535 {
                return Err(RewriteError::BadNumber { at: i });
            }
            self.numbered = true;
            if self.used.len() < n {
                self.used.resize(n, false);
            }
            self.used[n - 1] = true;
            n
        } else {
            self.bare += 1;
            if self.bare > 65_535 {
                return Err(RewriteError::BadNumber { at: i });
            }
            self.bare
        };
        if self.numbered && self.bare > 0 {
            return Err(RewriteError::MixedStyles);
        }
        self.max = self.max.max(n);
        Ok((end, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(sql: &str) -> (String, usize) {
        let r = to_dollar(sql).unwrap_or_else(|e| panic!("{sql:?}: {e}"));
        (r.sql, r.params)
    }

    fn err(sql: &str) -> RewriteError {
        to_dollar(sql).expect_err(sql)
    }

    #[test]
    fn bare_placeholders_are_numbered_in_order() {
        assert_eq!(ok("SELECT ? + ?, ?"), ("SELECT $1 + $2, $3".into(), 3));
        assert_eq!(
            ok("INSERT INTO t VALUES (?,?)"),
            ("INSERT INTO t VALUES ($1,$2)".into(), 2)
        );
        assert_eq!(ok("x=?"), ("x=$1".into(), 1));
    }

    #[test]
    fn numbered_placeholders_keep_their_numbers() {
        assert_eq!(ok("SELECT ?2, ?1, ?2"), ("SELECT $2, $1, $2".into(), 2));
        let all: Vec<String> = (1..=10).map(|n| format!("?{n}")).collect();
        let (sql, n) = ok(&format!("SELECT {}", all.join(", ")));
        assert_eq!(n, 10);
        assert!(sql.ends_with("$9, $10"), "{sql}");
        assert_eq!(
            ok("WHERE a = ?002 OR b = ?1"),
            ("WHERE a = $2 OR b = $1".into(), 2)
        );
    }

    #[test]
    fn no_placeholders_is_unchanged() {
        assert_eq!(ok("SELECT 1"), ("SELECT 1".into(), 0));
        assert_eq!(ok(""), (String::new(), 0));
    }

    #[test]
    fn strings_are_skipped() {
        assert_eq!(ok("SELECT '?', ?"), ("SELECT '?', $1".into(), 1));
        assert_eq!(
            ok("SELECT 'it''s ?', ?1"),
            ("SELECT 'it''s ?', $1".into(), 1)
        );
        assert_eq!(
            ok("SELECT '''?''' || ?"),
            ("SELECT '''?''' || $1".into(), 1)
        );
        assert_eq!(ok("SELECT '', ?"), ("SELECT '', $1".into(), 1));
        // A backslash is not an escape in a standard string...
        assert_eq!(ok(r"SELECT 'a\', ?"), (r"SELECT 'a\', $1".into(), 1));
        // ...but is in an E'' string.
        assert_eq!(ok(r"SELECT E'a\'?', ?"), (r"SELECT E'a\'?', $1".into(), 1));
        assert_eq!(ok(r"SELECT e'\\', ?"), (r"SELECT e'\\', $1".into(), 1));
        // An identifier ending in e is not an E string prefix.
        assert_eq!(
            ok(r"SELECT name'a\', ?"),
            (r"SELECT name'a\', $1".into(), 1)
        );
        assert_eq!(ok("SELECT X'3F', ?"), ("SELECT X'3F', $1".into(), 1));
    }

    #[test]
    fn quoted_identifiers_are_skipped() {
        assert_eq!(
            ok(r#"SELECT "a?b" FROM t WHERE x = ?"#),
            (r#"SELECT "a?b" FROM t WHERE x = $1"#.into(), 1)
        );
        assert_eq!(
            ok(r#"SELECT "a""?" , ?"#),
            (r#"SELECT "a""?" , $1"#.into(), 1)
        );
    }

    #[test]
    fn comments_are_skipped() {
        assert_eq!(
            ok("SELECT ? -- what?\n, ?"),
            ("SELECT $1 -- what?\n, $2".into(), 2)
        );
        assert_eq!(
            ok("SELECT ? -- trailing ?"),
            ("SELECT $1 -- trailing ?".into(), 1)
        );
        assert_eq!(ok("SELECT /* ? */ ?"), ("SELECT /* ? */ $1".into(), 1));
        assert_eq!(
            ok("SELECT /* a /* ? */ ? */ ?"),
            ("SELECT /* a /* ? */ ? */ $1".into(), 1)
        );
        assert_eq!(ok("SELECT 1 - -?"), ("SELECT 1 - -$1".into(), 1));
        assert_eq!(
            ok("SELECT 'a' /* ' */, ?"),
            ("SELECT 'a' /* ' */, $1".into(), 1)
        );
    }

    #[test]
    fn dollar_quotes_are_skipped() {
        assert_eq!(ok("SELECT $$ ? $$, ?"), ("SELECT $$ ? $$, $1".into(), 1));
        assert_eq!(
            ok("SELECT $fn$ it's ? $x$ $fn$, ?"),
            ("SELECT $fn$ it's ? $x$ $fn$, $1".into(), 1)
        );
        assert_eq!(
            ok("DO $body$ BEGIN PERFORM '?'; END $body$"),
            ("DO $body$ BEGIN PERFORM '?'; END $body$".into(), 0)
        );
        // `$` inside an identifier is not a dollar quote.
        assert_eq!(
            ok("SELECT a$b FROM t WHERE x = ?"),
            ("SELECT a$b FROM t WHERE x = $1".into(), 1)
        );
        assert_eq!(ok("SELECT a$$b, ?"), ("SELECT a$$b, $1".into(), 1));
    }

    #[test]
    fn casts_and_operators_around_placeholders() {
        assert_eq!(
            ok("WHERE id = ANY(?::bigint[])"),
            ("WHERE id = ANY($1::bigint[])".into(), 1)
        );
        assert_eq!(ok("SELECT ?||'x'"), ("SELECT $1||'x'".into(), 1));
        assert_eq!(ok("SELECT ? || ?"), ("SELECT $1 || $2".into(), 2));
        assert_eq!(ok("LIMIT ? OFFSET ?"), ("LIMIT $1 OFFSET $2".into(), 2));
        assert_eq!(
            ok("CASE WHEN ? THEN ? ELSE ? END"),
            ("CASE WHEN $1 THEN $2 ELSE $3 END".into(), 3)
        );
        assert_eq!(ok("SELECT arr[?]"), ("SELECT arr[$1]".into(), 1));
        assert_eq!(ok("SELECT (?)"), ("SELECT ($1)".into(), 1));
        assert_eq!(
            ok("SELECT details::jsonb->>'target' = ?"),
            ("SELECT details::jsonb->>'target' = $1".into(), 1)
        );
    }

    #[test]
    fn non_ascii_text_survives() {
        assert_eq!(
            ok("SELECT 'Grüße ?', ? -- ü?\n"),
            ("SELECT 'Grüße ?', $1 -- ü?\n".into(), 1)
        );
        assert_eq!(ok("SELECT ä, ?"), ("SELECT ä, $1".into(), 1));
    }

    #[test]
    fn mixed_styles_are_refused() {
        assert_eq!(err("SELECT ?, ?1"), RewriteError::MixedStyles);
        assert_eq!(err("SELECT ?1, ?"), RewriteError::MixedStyles);
    }

    #[test]
    fn existing_dollar_placeholders_are_refused() {
        assert_eq!(err("SELECT $1"), RewriteError::DollarPlaceholder { at: 7 });
        assert_eq!(
            err("SELECT ?, $2"),
            RewriteError::DollarPlaceholder { at: 10 }
        );
    }

    #[test]
    fn jsonb_operators_are_refused() {
        assert_eq!(
            err("SELECT d ?? 'k'"),
            RewriteError::JsonbOperator { at: 9 }
        );
        assert_eq!(err("SELECT ??"), RewriteError::JsonbOperator { at: 7 });
        assert_eq!(
            err("SELECT d ?| array['a']"),
            RewriteError::JsonbOperator { at: 9 }
        );
        assert_eq!(
            err("SELECT d ?& array['a']"),
            RewriteError::JsonbOperator { at: 9 }
        );
        assert_eq!(
            err("SELECT ('{}'::jsonb) ? 'k'"),
            RewriteError::OperatorPosition { at: 21 }
        );
        // After a bare word it cannot be told from `LIMIT ?`: it becomes a
        // placeholder and PostgreSQL rejects the result (documented).
        assert_eq!(
            ok("SELECT d::jsonb ? 'k'"),
            ("SELECT d::jsonb $1 'k'".into(), 1)
        );
        assert_eq!(
            err(r#"SELECT "d" ? 'k'"#),
            RewriteError::OperatorPosition { at: 11 }
        );
        assert_eq!(
            err("SELECT (d) ? 'k'"),
            RewriteError::OperatorPosition { at: 11 }
        );
        assert_eq!(err("SELECT 1 ?"), RewriteError::OperatorPosition { at: 9 });
        assert_eq!(err("SELECT ? ?"), RewriteError::OperatorPosition { at: 9 });
        assert_eq!(
            err("SELECT a[1] ? 'k'"),
            RewriteError::OperatorPosition { at: 12 }
        );
    }

    #[test]
    fn bad_numbers_are_refused() {
        assert_eq!(err("SELECT ?0"), RewriteError::BadNumber { at: 7 });
        assert_eq!(err("SELECT ?65536"), RewriteError::BadNumber { at: 7 });
        assert_eq!(
            err("SELECT ?99999999999999999999999"),
            RewriteError::BadNumber { at: 7 }
        );
        // 65535 itself is in range (alone it only lacks ?1 to ?65534).
        assert_eq!(
            err("SELECT ?65535"),
            RewriteError::MissingNumber { number: 1 }
        );
    }

    #[test]
    fn unterminated_things_are_refused() {
        assert!(matches!(
            err("SELECT 'abc"),
            RewriteError::Unterminated {
                what: "a string",
                at: 7
            }
        ));
        assert!(matches!(
            err("SELECT 'it''s"),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err(r"SELECT E'\'"),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err(r#"SELECT "abc"#),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err("SELECT /* ?"),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err("SELECT /* /* */ ?"),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err("SELECT $a$ ?"),
            RewriteError::Unterminated { .. }
        ));
        assert!(matches!(
            err("SELECT $$ ? $a$"),
            RewriteError::Unterminated { .. }
        ));
    }

    #[test]
    fn injection_shaped_text_stays_inside_its_string() {
        // A literal that looks like it closes itself and adds a placeholder.
        let (sql, n) = ok("SELECT '' '?'' OR 1=1 --', ?");
        assert_eq!(n, 1);
        assert_eq!(sql, "SELECT '' '?'' OR 1=1 --', $1");
    }

    #[test]
    fn continued_strings_keep_their_escape_rules() {
        // L1 (security review): `E'a'` continued on the next line by
        // `'\' , ?1 , \''` is ONE E string for PostgreSQL, so the `?1`
        // inside must stay untouched.
        let (sql, n) = ok("SELECT ?1, E'a'\n'\\' , ?1 , \\''");
        assert_eq!(sql, "SELECT $1, E'a'\n'\\' , ?1 , \\''");
        assert_eq!(n, 1);
        // `\r` is a newline too, and comments may sit between the parts.
        assert_eq!(
            ok("SELECT E'x'\r'\\'?', ?"),
            ("SELECT E'x'\r'\\'?', $1".into(), 1)
        );
        assert_eq!(
            ok("SELECT E'x' -- c\n  '\\'?' , ?"),
            ("SELECT E'x' -- c\n  '\\'?' , $1".into(), 1)
        );
        assert_eq!(
            ok("SELECT E'x'\n-- one\n-- two\n'\\'?', ?"),
            ("SELECT E'x'\n-- one\n-- two\n'\\'?', $1".into(), 1)
        );
        // Without a newline it is not a continuation: the second string is a
        // standard one, closed by its second quote, so the `?` after it
        // follows an operand (PostgreSQL rejects this text as well).
        assert_eq!(
            err("SELECT E'a' '\\'?', ?"),
            RewriteError::OperatorPosition { at: 15 }
        );
        // A block comment does not continue a string.
        assert_eq!(
            err("SELECT E'a' /* */\n'\\'?', ?"),
            RewriteError::OperatorPosition { at: 21 }
        );
        // A standard string continued: still no backslash escapes.
        assert_eq!(
            ok("SELECT 'a'\n'b\\', ?"),
            ("SELECT 'a'\n'b\\', $1".into(), 1)
        );
    }

    #[test]
    fn line_comments_end_at_carriage_return() {
        // L3: PostgreSQL ends `--` at `\r` as well.
        assert_eq!(
            ok("SELECT a -- note\r WHERE b = ?"),
            ("SELECT a -- note\r WHERE b = $1".into(), 1)
        );
        assert_eq!(
            ok("SELECT ? -- what?\r\n, ?"),
            ("SELECT $1 -- what?\r\n, $2".into(), 2)
        );
    }

    #[test]
    fn number_gaps_are_refused() {
        assert_eq!(
            err("SELECT ?1, ?3"),
            RewriteError::MissingNumber { number: 2 }
        );
        assert_eq!(err("SELECT ?2"), RewriteError::MissingNumber { number: 1 });
        assert_eq!(ok("SELECT ?2, ?1").1, 2);
    }

    #[test]
    fn vertical_tab_is_whitespace() {
        assert_eq!(ok("SELECT\x0b?"), ("SELECT\x0b$1".into(), 1));
        assert_eq!(
            err("SELECT 1\x0b?"),
            RewriteError::OperatorPosition { at: 9 }
        );
    }

    #[test]
    fn errors_render_without_sql_text() {
        let text = err("SELECT 'secret").to_string();
        assert!(!text.contains("secret"), "{text}");
    }
}
