//! Searching one mailbox on the IMAP server: the typed search program, the
//! `UID SEARCH` command built from it, and the bounded reading of the answer
//! (the newest UIDs and how many matched).
//!
//! Nothing a person typed is ever pasted into the command as IMAP syntax:
//! every word goes out through [`Command::astring`] (a quoted string with `"`
//! and `\` escaped, or a literal for non-ASCII text), and words with control
//! characters are refused before a program exists ([`SearchProgram::new`]).
//! The keys, dates and flags are fixed atoms the engine writes itself.
//! `CHARSET UTF-8` is sent only when a word is not plain ASCII (US-ASCII is
//! the default every server must accept); `RETURN (ALL)` (ESEARCH, RFC 4731)
//! only when the server lists `ESEARCH`.

use std::collections::BTreeSet;

use super::conn::Command;

/// Where the words are looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextKey {
    /// `SUBJECT`.
    Subject,
    /// `FROM`.
    From,
    /// `TO`.
    To,
    /// `BODY`: the text of the message, not its header.
    Body,
    /// `TEXT`: header and text.
    Text,
}

impl TextKey {
    fn atom(self) -> &'static str {
        match self {
            Self::Subject => "SUBJECT",
            Self::From => "FROM",
            Self::To => "TO",
            Self::Body => "BODY",
            Self::Text => "TEXT",
        }
    }
}

/// A calendar date for `SINCE` / `BEFORE`, written `d-Mon-yyyy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImapDate {
    year: u16,
    month: u8,
    day: u8,
}

impl ImapDate {
    /// The date, if it is a real one between the years 1900 and 9999.
    pub(crate) fn new(year: i16, month: i8, day: i8) -> Option<Self> {
        let year = u16::try_from(year)
            .ok()
            .filter(|y| (1900..=9999).contains(y))?;
        let month = u8::try_from(month).ok().filter(|m| (1..=12).contains(m))?;
        let day = u8::try_from(day).ok().filter(|d| (1..=31).contains(d))?;
        Some(Self { year, month, day })
    }

    fn wire(self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!(
            "{}-{}-{:04}",
            self.day,
            MONTHS[usize::from(self.month - 1)],
            self.year
        )
    }
}

/// Why a [`SearchProgram`] could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgramProblem {
    /// A word holds a control character (CR, LF, NUL, tab …).
    ControlCharacter,
    /// No word and no other condition: it would match every message.
    Empty,
}

/// A further text condition of a [`SearchProgram`], besides its words.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Condition {
    /// `key` holds the text.
    Key(TextKey, String),
    /// `OR TO … CC …`: a `To` or `Cc` recipient holds the text.
    ToOrCc(String),
}

impl Condition {
    fn text(&self) -> &str {
        match self {
            Self::Key(_, t) | Self::ToOrCc(t) => t,
        }
    }
}

/// What to look for in one mailbox. Always with `UNDELETED`: messages marked
/// for deletion are not shown anywhere else either. Its `Debug` leaves the
/// words out (it says only how many), so it can never log the search text.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SearchProgram {
    key: TextKey,
    words: Vec<String>,
    conditions: Vec<Condition>,
    since: Option<ImapDate>,
    before: Option<ImapDate>,
    unseen: bool,
    flagged: bool,
}

impl std::fmt::Debug for SearchProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchProgram")
            .field("key", &self.key)
            .field("words", &self.words.len())
            .field("conditions", &self.conditions.len())
            .field("since", &self.since)
            .field("before", &self.before)
            .field("unseen", &self.unseen)
            .field("flagged", &self.flagged)
            .finish()
    }
}

impl SearchProgram {
    /// A program that matches messages holding every one of `words` in `key`,
    /// every one of `conditions`, and the other conditions. The caller bounds
    /// the number and length of the words and conditions.
    pub(crate) fn new(
        key: TextKey,
        words: Vec<String>,
        conditions: Vec<Condition>,
        since: Option<ImapDate>,
        before: Option<ImapDate>,
        unseen: bool,
        flagged: bool,
    ) -> Result<Self, ProgramProblem> {
        if words
            .iter()
            .map(String::as_str)
            .chain(conditions.iter().map(Condition::text))
            .any(|w| w.chars().any(char::is_control))
        {
            return Err(ProgramProblem::ControlCharacter);
        }
        let words: Vec<String> = words.into_iter().filter(|w| !w.is_empty()).collect();
        let conditions: Vec<Condition> = conditions
            .into_iter()
            .filter(|c| !c.text().is_empty())
            .collect();
        if words.is_empty()
            && conditions.is_empty()
            && since.is_none()
            && before.is_none()
            && !unseen
            && !flagged
        {
            return Err(ProgramProblem::Empty);
        }
        Ok(Self {
            key,
            words,
            conditions,
            since,
            before,
            unseen,
            flagged,
        })
    }

    /// Whether a word is not plain ASCII (the command then names
    /// `CHARSET UTF-8`).
    pub(crate) fn needs_utf8(&self) -> bool {
        self.words
            .iter()
            .map(String::as_str)
            .chain(self.conditions.iter().map(Condition::text))
            .any(|w| !w.is_ascii())
    }

    /// The `UID SEARCH` command, with `RETURN (ALL)` when `esearch`.
    pub(crate) fn command(&self, esearch: bool) -> Command {
        let mut cmd = Command::new("UID SEARCH");
        if esearch {
            cmd = cmd.text(" RETURN (ALL)");
        }
        if self.needs_utf8() {
            cmd = cmd.text(" CHARSET UTF-8");
        }
        cmd = cmd.text(" UNDELETED");
        if self.unseen {
            cmd = cmd.text(" UNSEEN");
        }
        if self.flagged {
            cmd = cmd.text(" FLAGGED");
        }
        if let Some(since) = self.since {
            cmd = cmd.text(" SINCE ").text(&since.wire());
        }
        if let Some(before) = self.before {
            cmd = cmd.text(" BEFORE ").text(&before.wire());
        }
        for word in &self.words {
            cmd = cmd.text(" ").text(self.key.atom()).text(" ").astring(word);
        }
        for condition in &self.conditions {
            cmd = match condition {
                Condition::Key(key, text) => cmd.text(" ").text(key.atom()).text(" ").astring(text),
                Condition::ToOrCc(text) => {
                    cmd.text(" OR TO ").astring(text).text(" CC ").astring(text)
                }
            };
        }
        cmd
    }
}

/// The newest (highest) `keep` UIDs of a search answer and how many matched.
/// This keeps at most `keep` UIDs, and a range (`1:4294967295`) costs at
/// most `keep` steps. The answer line itself is still read whole first: a
/// plain `* SEARCH` line that the IMAP parser understands arrives as one
/// list of every UID it names, and an `* ESEARCH` line is read as text; both
/// are bounded only by the session's line limit (16 MiB), so one answer can
/// briefly hold a few million UIDs before they are fed here.
#[derive(Debug)]
pub(crate) struct Newest {
    keep: usize,
    uids: BTreeSet<u32>,
    matched: u64,
}

impl Newest {
    pub(crate) fn new(keep: usize) -> Self {
        Self {
            keep,
            uids: BTreeSet::new(),
            matched: 0,
        }
    }

    fn insert(&mut self, uid: u32) {
        self.uids.insert(uid);
        if self.uids.len() > self.keep {
            self.uids.pop_first();
        }
    }

    /// One matching UID (0 is no UID and is left out).
    pub(crate) fn uid(&mut self, uid: u32) {
        if uid == 0 {
            return;
        }
        self.matched = self.matched.saturating_add(1);
        self.insert(uid);
    }

    /// The matching UIDs `a` to `b` (either order): at most `keep` steps.
    pub(crate) fn range(&mut self, a: u32, b: u32) {
        let (low, high) = (a.min(b).max(1), a.max(b));
        if high == 0 {
            return;
        }
        self.matched = self.matched.saturating_add(u64::from(high - low) + 1);
        let mut uid = high;
        for _ in 0..self.keep {
            self.insert(uid);
            // Taken out again: every lower one would be too.
            if !self.uids.contains(&uid) || uid == low {
                break;
            }
            uid -= 1;
        }
    }

    /// The newest UIDs, ascending, and how many matched.
    pub(crate) fn finish(self) -> (Vec<u32>, u64) {
        (self.uids.into_iter().collect(), self.matched)
    }
}

/// What the server answered to a [`SearchProgram`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SearchAnswer {
    /// The newest UIDs (ascending, at most the number asked for) and how many
    /// matched in all.
    Found { newest: Vec<u32>, matched: u64 },
    /// `NO [BADCHARSET]`: the server cannot search for this text.
    BadCharset,
    /// Another `NO` or `BAD`, with its response code (never its text).
    Refused { code: Option<String> },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_written_as_imap_dates() {
        assert_eq!(ImapDate::new(2024, 2, 1).unwrap().wire(), "1-Feb-2024");
        assert_eq!(ImapDate::new(1999, 12, 31).unwrap().wire(), "31-Dec-1999");
        assert!(ImapDate::new(1899, 1, 1).is_none());
        assert!(ImapDate::new(2024, 13, 1).is_none());
        assert!(ImapDate::new(2024, 1, 0).is_none());
    }

    #[test]
    fn control_characters_and_empty_programs_are_refused() {
        for bad in ["a\r\nb", "a\nb", "a\0b", "a\tb", "a\u{7f}b", "a\u{85}b"] {
            assert_eq!(
                SearchProgram::new(
                    TextKey::Text,
                    vec![bad.into()],
                    Vec::new(),
                    None,
                    None,
                    false,
                    false
                ),
                Err(ProgramProblem::ControlCharacter),
                "{bad:?}"
            );
            assert_eq!(
                SearchProgram::new(
                    TextKey::Text,
                    Vec::new(),
                    vec![Condition::ToOrCc(bad.into())],
                    None,
                    None,
                    false,
                    false
                ),
                Err(ProgramProblem::ControlCharacter),
                "{bad:?}"
            );
        }
        assert_eq!(
            SearchProgram::new(
                TextKey::Text,
                vec![String::new()],
                vec![Condition::Key(TextKey::From, String::new())],
                None,
                None,
                false,
                false
            ),
            Err(ProgramProblem::Empty)
        );
        assert!(SearchProgram::new(
            TextKey::Text,
            Vec::new(),
            Vec::new(),
            None,
            None,
            true,
            false
        )
        .is_ok());
        assert!(SearchProgram::new(
            TextKey::Text,
            Vec::new(),
            vec![Condition::Key(TextKey::From, "ada".into())],
            None,
            None,
            false,
            false
        )
        .is_ok());
    }

    #[test]
    fn conditions_go_out_as_fixed_keys_and_quoted_text() {
        let program = SearchProgram::new(
            TextKey::Text,
            vec!["plan".into()],
            vec![
                Condition::Key(TextKey::From, "a\"b".into()),
                Condition::ToOrCc("lee) OR ALL (".into()),
                Condition::Key(TextKey::Subject, "q1".into()),
            ],
            None,
            None,
            false,
            false,
        )
        .unwrap();
        assert!(!program.needs_utf8());
        let with_utf8 = SearchProgram::new(
            TextKey::Text,
            Vec::new(),
            vec![Condition::ToOrCc("müller".into())],
            None,
            None,
            false,
            false,
        )
        .unwrap();
        assert!(with_utf8.needs_utf8());
        assert!(!format!("{program:?}").contains("plan"));
    }

    #[test]
    fn newest_keeps_only_the_highest_uids() {
        let mut n = Newest::new(3);
        for uid in [5, 1, 9, 0, 7, 2] {
            n.uid(uid);
        }
        n.range(20, 18);
        n.range(1, u32::MAX);
        let (uids, matched) = n.finish();
        assert_eq!(uids, vec![u32::MAX - 2, u32::MAX - 1, u32::MAX]);
        assert_eq!(matched, 5 + 3 + u64::from(u32::MAX));

        let mut n = Newest::new(2);
        n.range(10, 20);
        n.range(3, 4);
        assert_eq!(n.finish(), (vec![19, 20], 13));
    }
}
