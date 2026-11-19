//! Low-level encoders for outgoing messages: header folding, RFC 2047 encoded words,
//! RFC 2231 parameters, quoted-printable, base64 and dates.
//!
//! Everything here produces 7-bit output, except addresses with non-ASCII characters
//! (which need `SMTPUTF8` and are written as UTF-8, RFC 6532).

use base64::Engine as _;

use crate::error::{Error, Result};

/// Preferred maximum line length (RFC 5322 2.1.1), without CRLF.
pub(crate) const LINE: usize = 78;
/// Bytes of UTF-8 per RFC 2047 encoded word. 39 bytes give 52 base64 characters and
/// a 64-character word, which fits on a line after most header names.
const WORD_BYTES: usize = 39;
/// Characters per base64 body line (RFC 2045 6.8).
const B64_LINE: usize = 76;
/// Characters per quoted-printable line, including a soft line break `=`.
const QP_LINE: usize = 76;

/// Rejects control characters (CR, LF, NUL …) in a header value. Line breaks in a
/// value could inject headers. A tab is allowed only if `allow_tab`.
pub(crate) fn check_text(field: &'static str, value: &str, allow_tab: bool) -> Result<()> {
    if let Some(c) = value
        .chars()
        .find(|&c| c.is_control() && !(allow_tab && c == '\t'))
    {
        let what = match c {
            '\r' | '\n' => "must not contain line breaks".to_owned(),
            '\0' => "must not contain NUL characters".to_owned(),
            c => format!("must not contain control character U+{:04X}", u32::from(c)),
        };
        return Err(Error::InvalidDraft {
            field,
            reason: what,
        });
    }
    Ok(())
}

/// Checks an address (`local@domain`) for use in headers and in `MAIL FROM` /
/// `RCPT TO`. Quoted local parts and address literals are not supported. Returns
/// whether the address contains non-ASCII characters (which needs `SMTPUTF8`).
pub(crate) fn check_address(field: &'static str, address: &str) -> Result<bool> {
    const SPECIALS: &[char] = &['<', '>', '(', ')', '[', ']', '\\', ',', ';', ':', '"', '@'];
    let bad = |reason: &str| Error::InvalidDraft {
        field,
        reason: format!("{reason}: {}", crate::error::server_text(address)),
    };
    check_text(field, address, false)?;
    if address.len() > 254 {
        return Err(bad("address is too long"));
    }
    let Some((local, domain)) = address.rsplit_once('@') else {
        return Err(bad("not an email address"));
    };
    if local.is_empty() || domain.is_empty() {
        return Err(bad("not an email address"));
    }
    let dot_atom_ok = |s: &str| {
        !s.starts_with('.')
            && !s.ends_with('.')
            && !s.contains("..")
            && !s
                .chars()
                .any(|c| c.is_whitespace() || SPECIALS.contains(&c))
    };
    if !dot_atom_ok(local) || !dot_atom_ok(domain) {
        return Err(bad("unsupported characters in address"));
    }
    if !domain
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
    {
        return Err(bad("unsupported characters in domain"));
    }
    Ok(!address.is_ascii())
}

/// RFC 2047 `B` encoded words for `text`, each at most [`WORD_BYTES`] of UTF-8,
/// split on character boundaries.
pub(crate) fn encoded_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = start;
        for (i, c) in text[start..].char_indices() {
            let next = start + i + c.len_utf8();
            if next - start > WORD_BYTES && end > start {
                break;
            }
            end = next;
        }
        let chunk = &text[start..end];
        words.push(format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(chunk)
        ));
        start = end;
    }
    words
}

/// Tokens for an unstructured header value such as `Subject`: plain words when the
/// text is ASCII and safe, encoded words otherwise.
pub(crate) fn unstructured(text: &str) -> Vec<String> {
    let ascii_ok = text.is_ascii()
        && !text.contains("=?")
        && text.split_whitespace().all(|w| w.len() <= LINE - 10);
    if ascii_ok {
        text.split_whitespace().map(str::to_owned).collect()
    } else {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        encoded_words(&collapsed)
    }
}

fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// Tokens for a display name (RFC 5322 phrase): atoms, a quoted string, or encoded
/// words for non-ASCII names.
pub(crate) fn phrase(name: &str) -> Vec<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if !name.is_ascii() {
        return encoded_words(&name);
    }
    if !name.contains("=?") && name.chars().all(|c| c == ' ' || is_atext(c)) {
        return name.split(' ').map(str::to_owned).collect();
    }
    let mut quoted = String::with_capacity(name.len() + 2);
    quoted.push('"');
    for c in name.chars() {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    vec![quoted]
}

/// Writes `Name: tokens…` folded at whitespace so lines stay within [`LINE`]
/// characters where the tokens allow it. Ends with CRLF.
pub(crate) fn fold(out: &mut String, name: &str, tokens: &[String]) {
    out.push_str(name);
    out.push(':');
    let mut line_len = name.len() + 1;
    if tokens.is_empty() {
        out.push_str(" \r\n");
        return;
    }
    for (i, token) in tokens.iter().enumerate() {
        let width = token.chars().count();
        if i > 0 && line_len + 1 + width > LINE {
            out.push_str("\r\n");
            line_len = 0;
        }
        out.push(' ');
        out.push_str(token);
        line_len += 1 + width;
    }
    out.push_str("\r\n");
}

/// Whether a parameter value can be written as a plain quoted string.
fn simple_param(value: &str) -> bool {
    value.is_ascii()
        && value.len() <= 60
        && !value.contains("=?")
        && value
            .chars()
            .all(|c| (' '..='~').contains(&c) && c != '"' && c != '\\')
}

/// Tokens for a MIME parameter such as `filename`, RFC 2231 encoded (with
/// continuations) when the value is not short plain ASCII. The last token has no
/// trailing `;`; callers add separators.
pub(crate) fn parameter(name: &str, value: &str) -> Vec<String> {
    if simple_param(value) {
        return vec![format!("{name}=\"{value}\"")];
    }
    let mut encoded = String::new();
    let mut pieces: Vec<String> = Vec::new();
    for b in value.bytes() {
        let piece = if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            char::from(b).to_string()
        } else {
            format!("%{b:02X}")
        };
        // Keep each continuation reasonably short; never split a %XX triplet.
        if encoded.len() + piece.len() > 45 {
            pieces.push(std::mem::take(&mut encoded));
        }
        encoded.push_str(&piece);
    }
    pieces.push(encoded);
    if pieces.len() == 1 {
        return vec![format!("{name}*=UTF-8''{}", pieces[0])];
    }
    pieces
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i == 0 {
                format!("{name}*0*=UTF-8''{p}")
            } else {
                format!("{name}*{i}*={p}")
            }
        })
        .collect()
}

/// Joins parameter token groups with `;` separators: `value; a=1; b=2`.
pub(crate) fn with_params(value: &str, params: &[Vec<String>]) -> Vec<String> {
    let mut tokens = vec![value.to_owned()];
    for group in params {
        for token in group {
            if let Some(last) = tokens.last_mut() {
                last.push(';');
            }
            tokens.push(token.clone());
        }
    }
    tokens
}

/// Converts any line ending (`\r\n`, `\n`, lone `\r`) to CRLF and makes sure the
/// text ends with CRLF.
pub(crate) fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 32 + 2);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            c => out.push(c),
        }
    }
    if !out.ends_with("\r\n") {
        out.push_str("\r\n");
    }
    out
}

/// Content transfer encoding chosen for a text body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextEncoding {
    SevenBit,
    QuotedPrintable,
    Base64,
}

impl TextEncoding {
    pub fn name(self) -> &'static str {
        match self {
            Self::SevenBit => "7bit",
            Self::QuotedPrintable => "quoted-printable",
            Self::Base64 => "base64",
        }
    }
}

/// Picks the transfer encoding for CRLF text: `7bit` for short-lined ASCII,
/// `base64` for mostly non-ASCII text, `quoted-printable` otherwise. Text that
/// contains `=_` (the boundary prefix) is never sent as `7bit`, so a boundary can
/// never occur in a body.
pub(crate) fn choose_text_encoding(text: &str) -> TextEncoding {
    let long_lines = text.split("\r\n").any(|l| l.len() > LINE);
    if text.is_ascii() && !long_lines && !text.contains("=_") {
        return TextEncoding::SevenBit;
    }
    let non_ascii = text.bytes().filter(|b| !b.is_ascii()).count();
    if non_ascii * 3 > text.len() {
        TextEncoding::Base64
    } else {
        TextEncoding::QuotedPrintable
    }
}

/// Quoted-printable (RFC 2045 6.7) of CRLF text. Output lines are at most
/// [`QP_LINE`] characters; `.` and `From ` at the start of a line are encoded too.
pub(crate) fn quoted_printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 11 / 10 + 8);
    let lines: Vec<&str> = text
        .strip_suffix("\r\n")
        .unwrap_or(text)
        .split("\r\n")
        .collect();
    for line in lines {
        let bytes = line.as_bytes();
        let mut len = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            let last = i + 1 == bytes.len();
            let at_start = len == 0;
            let literal = match b {
                b'=' => false,
                b' ' | b'\t' => !last,
                b'.' => !at_start,
                b'F' => !(at_start && bytes[i..].starts_with(b"From ")),
                33..=126 => true,
                _ => false,
            };
            let piece = if literal {
                char::from(b).to_string()
            } else {
                format!("={b:02X}")
            };
            // Leave room for the soft break `=`.
            if len + piece.len() > QP_LINE - 1 {
                out.push_str("=\r\n");
                len = 0;
                if b == b'.' && piece == "." {
                    out.push_str("=2E");
                    len = 3;
                    continue;
                }
            }
            out.push_str(&piece);
            len += piece.len();
        }
        out.push_str("\r\n");
    }
    out
}

/// Base64 in lines of [`B64_LINE`] characters, each ending with CRLF.
pub(crate) fn base64_lines(data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / B64_LINE * 2 + 2);
    for chunk in encoded.as_bytes().chunks(B64_LINE) {
        // Base64 output is ASCII.
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\r\n");
    }
    out
}

/// Formats Unix time as an RFC 5322 date in UTC, e.g. `Mon, 03 Jun 2024 10:00:00 +0000`.
pub(crate) fn rfc5322_date(unix: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let weekday = DAYS[usize::try_from(days.rem_euclid(7)).unwrap_or(0)];
    let month_name = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
    format!(
        "{weekday}, {day:02} {month_name} {year:04} {:02}:{:02}:{:02} +0000",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(rfc5322_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(
            rfc5322_date(1_717_408_800),
            "Mon, 03 Jun 2024 10:00:00 +0000"
        );
        assert_eq!(rfc5322_date(951_782_400), "Tue, 29 Feb 2000 00:00:00 +0000");
        assert_eq!(
            crate::mime::parse_rfc822_date(&rfc5322_date(1_893_456_000)),
            Some(1_893_456_000)
        );
    }

    #[test]
    fn encoded_words_split_on_char_boundaries() {
        let text = "ü".repeat(40);
        let words = encoded_words(&text);
        assert!(words.len() > 1);
        assert!(words.iter().all(|w| w.len() <= 75), "{words:?}");
        let joined = format!("Subject: {}\r\n\r\n", words.join("\r\n "));
        let parsed = mail_parser::MessageParser::new()
            .parse_headers(joined.as_bytes())
            .unwrap();
        assert_eq!(parsed.subject(), Some(text.as_str()));
    }

    #[test]
    fn quoted_printable_round_trip_and_line_length() {
        let text = crlf(&format!(
            ".dot\nFrom here\ntrailing space \n{}\nGrüße = gleich",
            "x".repeat(200)
        ));
        let qp = quoted_printable(&text);
        assert!(qp.split("\r\n").all(|l| l.len() <= 76), "{qp}");
        assert!(qp.is_ascii());
        assert!(qp.starts_with("=2Edot\r\n=46rom here\r\ntrailing space=20\r\n"));
        let raw = format!(
            "Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\r\n{qp}"
        );
        let parsed = mail_parser::MessageParser::new()
            .parse(raw.as_bytes())
            .unwrap();
        assert_eq!(
            parsed.body_text(0).unwrap().replace("\r\n", "\n"),
            text.replace("\r\n", "\n")
        );
    }

    #[test]
    fn line_endings_are_normalised() {
        assert_eq!(crlf("a\nb\r\nc\rd"), "a\r\nb\r\nc\r\nd\r\n");
        assert_eq!(crlf(""), "\r\n");
    }

    #[test]
    fn rfc2231_parameters() {
        assert_eq!(parameter("filename", "a.pdf"), ["filename=\"a.pdf\""]);
        assert_eq!(
            parameter("filename", "Bericht über.pdf"),
            ["filename*=UTF-8''Bericht%20%C3%BCber.pdf"]
        );
        let long = parameter("filename", &"ä".repeat(30));
        assert!(long.len() > 1);
        assert!(long[0].starts_with("filename*0*=UTF-8''"));
        assert!(long[1].starts_with("filename*1*="));
    }

    #[test]
    fn addresses() {
        assert_eq!(check_address("to", "ada@example.org").ok(), Some(false));
        assert_eq!(
            check_address("to", "jürgen@bücher.example").ok(),
            Some(true)
        );
        for bad in [
            "ada",
            "@example.org",
            "ada@",
            "ada@example.org\r\nBcc: x@y.z",
            "ada@exa\nmple.org",
            "a da@example.org",
            "<ada@example.org>",
            "ada@example.org>",
            "a,b@example.org",
            "ada@[127.0.0.1]",
            ".ada@example.org",
            "ada@exam_ple.org",
        ] {
            assert!(check_address("to", bad).is_err(), "accepted {bad:?}");
        }
    }
}
