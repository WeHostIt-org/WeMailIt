//! Searching events (`design/mockups/calendar-next.html`, view 3, decisions
//! 8 and 9): the stored copy of the shown calendars, from two years back to
//! two years ahead.
//!
//! - **Where.** Only WeMailIt's own index of events (`calendar_events`):
//!   the mail server is never asked, so a search works offline in the
//!   desktop app and puts no load on Mailcow. No table of its own: the
//!   index rows of the window are read in id order in bounded batches and
//!   matched here, in Rust, so SQLite and PostgreSQL find the same events in
//!   the same order.
//! - **Hidden calendars** keep no events (they are never downloaded), so
//!   they are not searched; the client names them and offers to show one.
//! - **What matches.** The title, the place, the notes and the people (the
//!   organizer's and each attendee's name and address), with the mail
//!   search's rule ([`crate::search`]): the text is plain words, never query
//!   syntax; every word must be found as a whole word, the last one also as
//!   the start of a longer word; case and accents are ignored; punctuation
//!   splits words.
//! - **Repeating events** show once: a series at its next occurrence (or,
//!   with none ahead, its latest one), a changed occurrence (its own row)
//!   at its own time. The series' own row is expanded as a range is, so a
//!   day left out (`EXDATE`) or changed on its own is never its next time;
//!   a changed day is found by its own text. Of a series and its changed
//!   days that match, the soonest ahead is shown (else the latest past).
//! - **Bounded.** At most [`MAX_SEARCH_CHARS`] characters and
//!   [`MAX_SEARCH_WORDS`] words (longer text is refused, never cut); at
//!   most [`MAX_SEARCH_ROWS`] index rows and [`MAX_SEARCH_BYTES`] of them
//!   read, [`MAX_SEARCH_MATCHES`] matching rows expanded within one work
//!   budget, [`SEARCH_TIME`] from the moment the first reader connection is
//!   held to the last result placed, and [`MAX_SEARCH_RESULTS`] upcoming
//!   and as many past results (then `truncated`). A search takes one of the
//!   events queries' turns ([`super::RANGES_PER_OWNER`]) and one of the
//!   engine's [`SEARCHES_ENGINE_WIDE`] search turns (fewer than the reader
//!   connections); waiting longer than [`SEARCH_WAIT`] for either, or
//!   [`SEARCH_READER_WAIT`] for a reader, answers busy (try again), never
//!   an empty result.
//! - **Never holding a reader while matching.** Each batch of
//!   [`SEARCH_BATCH`] rows is read in a short read of its own (a keyset
//!   cursor on the event id, up to the highest id stored when the search
//!   began); the reader is given back, then the batch is parsed and matched
//!   off the async threads. A row changed between two batches may be missed
//!   or seen in either version, never twice. A search whose caller is gone
//!   (the request was dropped) stops at the next batch.
//! - **Privacy.** The words are never logged or audited.

use serde::Serialize;

use super::event::{Details, StoredPerson};
use super::Occurrence;
use crate::error::Result;

/// Most characters of a search text (the mail search's).
pub const MAX_SEARCH_CHARS: usize = 200;
/// Most words of a search text.
pub const MAX_SEARCH_WORDS: usize = 10;
/// How far back a search looks: two years (731 days).
pub const SEARCH_BACK_SECONDS: i64 = 731 * 86_400;
/// How far ahead a search looks: two years (731 days).
pub const SEARCH_AHEAD_SECONDS: i64 = 731 * 86_400;
/// Most upcoming results, and most past results, of one search.
pub const MAX_SEARCH_RESULTS: usize = 100;
/// Most index rows one search reads (then `truncated`).
pub const MAX_SEARCH_ROWS: usize = 20_000;
/// Most bytes of index rows one search reads (then `truncated`).
pub const MAX_SEARCH_BYTES: usize = 64 * 1024 * 1024;
/// Most matching index rows one search expands (then `truncated`).
pub const MAX_SEARCH_MATCHES: usize = 2_000;
/// How long one search may read, match and place its results, from the
/// moment its first reader connection is held (then `truncated`).
pub const SEARCH_TIME: std::time::Duration = std::time::Duration::from_secs(5);
/// Index rows read in one batch.
pub(crate) const SEARCH_BATCH: usize = 500;
/// Searches running at once in the whole engine: fewer than its reader
/// connections, so searches can never take them all.
pub const SEARCHES_ENGINE_WIDE: usize = 2;
/// The longest a search waits for its turn, then busy.
pub const SEARCH_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// The longest a search waits for a reader connection, then busy.
pub const SEARCH_READER_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The caps of one search (the constants above; smaller in tests).
#[derive(Debug, Clone)]
pub(crate) struct SearchCaps {
    pub rows: usize,
    pub bytes: usize,
    pub matches: usize,
    pub results: usize,
    pub batch: usize,
    pub time: std::time::Duration,
    /// Tests: the search waits here after reading each batch, before
    /// matching it.
    #[cfg(test)]
    pub pause: Option<std::sync::Arc<SearchPause>>,
}

impl Default for SearchCaps {
    fn default() -> Self {
        Self {
            rows: MAX_SEARCH_ROWS,
            bytes: MAX_SEARCH_BYTES,
            matches: MAX_SEARCH_MATCHES,
            results: MAX_SEARCH_RESULTS,
            batch: SEARCH_BATCH,
            time: SEARCH_TIME,
            #[cfg(test)]
            pause: None,
        }
    }
}

/// Tests: holds a search between reading a batch and matching it.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct SearchPause {
    /// Told each time a batch was read (and the reader given back).
    pub read: tokio::sync::Notify,
    /// One permit lets one batch be matched.
    pub go: tokio::sync::Semaphore,
}

#[cfg(test)]
impl Default for SearchPause {
    fn default() -> Self {
        Self {
            read: tokio::sync::Notify::new(),
            go: tokio::sync::Semaphore::new(0),
        }
    }
}
/// Most characters of an excerpt.
pub const MAX_EXCERPT_CHARS: usize = 160;

/// A search of events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSearch {
    /// What was typed (plain words).
    pub text: String,
    /// The viewer's IANA zone: floating and all-day events are placed in it.
    pub time_zone: String,
    /// Also the meetings the account declined (left out by default).
    pub show_declined: bool,
}

/// Where a result matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchField {
    /// The title.
    Title,
    /// The place.
    Place,
    /// The notes (description).
    Notes,
    /// The organizer or an attendee (name or address).
    People,
}

/// One event found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    /// The occurrence shown: a series' next one (or latest past one), a
    /// changed occurrence's own.
    pub occurrence: Occurrence,
    /// It has not ended yet (`end` after the search's `now`).
    pub upcoming: bool,
    /// Where the words were found, in this order: title, place, notes,
    /// people.
    pub matched: Vec<SearchField>,
    /// When the title did not match: a short piece of the notes, or the
    /// person, where a word was found (plain text).
    pub excerpt: Option<String>,
    /// How a series repeats (shown in words), `None` for one that does not
    /// (or a changed occurrence).
    pub rule: Option<super::RuleSummary>,
}

/// What a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchResults {
    /// Upcoming ones first, soonest first; then past ones, newest first.
    pub hits: Vec<SearchHit>,
    /// Start of the window searched (Unix seconds).
    pub from: i64,
    /// End of the window searched (Unix seconds).
    pub to: i64,
    /// The time "upcoming" and "past" were told apart at.
    pub now: i64,
    /// Not everything could be searched or shown (a cap, or the time ran
    /// out): the results may be incomplete, even when there are none.
    pub truncated: bool,
}

/// The words of a search, ready to match ([`Matcher::new`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Matcher {
    /// Each typed word's tokens; the last token of the last one is a
    /// prefix.
    phrases: Vec<Vec<String>>,
}

/// The text of one row a search looks at.
#[derive(Debug, Clone, Default)]
pub(crate) struct RowText<'a> {
    pub title: &'a str,
    pub place: &'a str,
    pub notes: &'a str,
    pub people: Vec<&'a StoredPerson>,
}

impl<'a> RowText<'a> {
    /// The text of an indexed row (its `data`'s title and place, its
    /// `details`).
    pub(crate) fn of(title: &'a str, place: &'a str, details: &'a Details) -> Self {
        Self {
            title,
            place,
            notes: &details.description,
            people: details
                .organizer
                .iter()
                .chain(details.attendees.iter())
                .collect(),
        }
    }
}

/// How a row matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowMatch {
    pub matched: Vec<SearchField>,
    pub excerpt: Option<String>,
}

/// Whether the tokens `hay` hold `phrase` next to each other, in order;
/// `prefix`: its last token may start a longer one.
fn holds(hay: &[String], phrase: &[String], prefix: bool) -> bool {
    if phrase.is_empty() || phrase.len() > hay.len() {
        return false;
    }
    let last = phrase.len() - 1;
    hay.windows(phrase.len()).any(|w| {
        w.iter().zip(phrase).enumerate().all(|(i, (h, p))| {
            if prefix && i == last {
                h.starts_with(p.as_str())
            } else {
                h == p
            }
        })
    })
}

/// A person as one line: `Name <address>`, or whichever is known.
fn person_line(p: &StoredPerson) -> String {
    match (p.name.as_deref(), p.address.as_deref()) {
        (Some(n), Some(a)) => format!("{n} <{a}>"),
        (Some(n), None) => n.to_owned(),
        (None, Some(a)) => a.to_owned(),
        (None, None) => String::new(),
    }
}

/// `text` cut to at most [`MAX_EXCERPT_CHARS`] characters, with "…" when cut.
fn capped(text: &str) -> String {
    if text.chars().count() <= MAX_EXCERPT_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MAX_EXCERPT_CHARS - 1).collect();
    out.push('…');
    out
}

impl Matcher {
    /// The words of `text`, or `None` when no word can match anything
    /// (only punctuation or symbols).
    ///
    /// # Errors
    ///
    /// [`crate::error::Error::InvalidConfig`] (`search.text`) when the text
    /// is longer than [`MAX_SEARCH_CHARS`] characters or has more than
    /// [`MAX_SEARCH_WORDS`] words.
    pub(crate) fn new(text: &str) -> Result<Option<Self>> {
        let Some(terms) = crate::search::search_terms(text, MAX_SEARCH_CHARS, MAX_SEARCH_WORDS)?
        else {
            return Ok(None);
        };
        let phrases: Vec<Vec<String>> = terms
            .words()
            .iter()
            .map(|w| crate::search::tokens(w))
            .filter(|t| !t.is_empty())
            .collect();
        Ok((!phrases.is_empty()).then_some(Self { phrases }))
    }

    /// Whether `token` is one a search word asks for (whole, or the start
    /// of it for the last word's last token).
    fn wanted(&self, token: &str) -> bool {
        let last = self.phrases.len() - 1;
        self.phrases.iter().enumerate().any(|(i, phrase)| {
            phrase.iter().enumerate().any(|(k, p)| {
                if i == last && k + 1 == phrase.len() {
                    token.starts_with(p.as_str())
                } else {
                    token == p
                }
            })
        })
    }

    /// How `row` matches, or `None` when some word is in none of its
    /// fields. Each word must be found within one field (one person).
    pub(crate) fn matches(&self, row: &RowText<'_>) -> Option<RowMatch> {
        let last = self.phrases.len() - 1;
        let title = crate::search::tokens(row.title);
        let place = crate::search::tokens(row.place);
        let notes = crate::search::tokens(row.notes);
        let people: Vec<Vec<String>> = row
            .people
            .iter()
            .map(|p| {
                let mut t = p.name.as_deref().map_or_default(crate::search::tokens);
                t.extend(p.address.as_deref().map_or_default(crate::search::tokens));
                t
            })
            .collect();
        let mut found = [false; 4];
        for (i, phrase) in self.phrases.iter().enumerate() {
            let prefix = i == last;
            let mut any = false;
            for (f, hay) in [&title, &place, &notes].into_iter().enumerate() {
                if holds(hay, phrase, prefix) {
                    found[f] = true;
                    any = true;
                }
            }
            if people.iter().any(|p| holds(p, phrase, prefix)) {
                found[3] = true;
                any = true;
            }
            if !any {
                return None;
            }
        }
        let fields = [
            SearchField::Title,
            SearchField::Place,
            SearchField::Notes,
            SearchField::People,
        ];
        let matched: Vec<SearchField> = fields
            .into_iter()
            .zip(found)
            .filter_map(|(f, hit)| hit.then_some(f))
            .collect();
        let excerpt = if found[0] {
            None
        } else if found[2] {
            self.notes_excerpt(row.notes)
        } else if found[3] {
            row.people
                .iter()
                .zip(&people)
                .find(|(_, t)| self.phrases.iter().any(|ph| holds(t, ph, true)))
                .map(|(p, _)| capped(&person_line(p)))
        } else {
            None
        };
        Some(RowMatch { matched, excerpt })
    }

    /// A few words of `notes` around the first word a search word finds:
    /// up to 5 before and 12 after, "…" where cut, on one line.
    fn notes_excerpt(&self, notes: &str) -> Option<String> {
        let words: Vec<&str> = notes.split_whitespace().collect();
        let at = words
            .iter()
            .position(|w| crate::search::tokens(w).iter().any(|t| self.wanted(t)))?;
        let start = at.saturating_sub(5);
        let end = (at + 13).min(words.len());
        let mut out = String::new();
        if start > 0 {
            out.push('…');
        }
        out.push_str(&words[start..end].join(" "));
        if end < words.len() {
            out.push('…');
        }
        Some(capped(&out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: Option<&str>, address: Option<&str>) -> StoredPerson {
        StoredPerson {
            name: name.map(str::to_owned),
            address: address.map(str::to_owned),
            status: None,
            role: None,
        }
    }

    fn row<'a>(title: &'a str, place: &'a str, notes: &'a str) -> RowText<'a> {
        RowText {
            title,
            place,
            notes,
            people: Vec::new(),
        }
    }

    fn m(text: &str) -> Matcher {
        Matcher::new(text).unwrap().unwrap()
    }

    #[test]
    fn words_match_whole_the_last_also_as_a_start() {
        let r = row("Design Review", "Room 3", "");
        assert!(m("review").matches(&r).is_some());
        assert!(m("rev").matches(&r).is_some(), "the last word is a prefix");
        assert!(
            m("REVIEW design").matches(&r).is_some(),
            "any order, any case"
        );
        assert!(
            m("rev design").matches(&r).is_none(),
            "only the last word is a prefix"
        );
        assert!(m("reveiw").matches(&r).is_none());
        assert!(
            m("view").matches(&r).is_none(),
            "words start at a word's start"
        );
        // Every word must be found, in any of the fields.
        assert!(m("design room").matches(&r).is_some());
        assert!(m("design kitchen").matches(&r).is_none());
    }

    #[test]
    fn accents_and_punctuation_are_ignored() {
        let r = row("Café Müller", "", "");
        assert!(m("cafe muller").matches(&r).is_some());
        assert!(m("müll").matches(&r).is_some());
        let dana = person(None, Some("dana.reyes@example.com"));
        let r = RowText {
            people: vec![&dana],
            ..row("Lunch", "", "")
        };
        // The address's words, in order.
        assert!(m("dana.reyes@example").matches(&r).is_some());
        assert!(m("reyes").matches(&r).is_some());
    }

    #[test]
    fn nothing_that_can_match_is_none_and_long_text_is_refused() {
        assert!(Matcher::new("  ").unwrap().is_none());
        assert!(Matcher::new("--- *** \"").unwrap().is_none());
        assert!(Matcher::new(&"a".repeat(MAX_SEARCH_CHARS + 1)).is_err());
        assert!(Matcher::new(&"a ".repeat(MAX_SEARCH_WORDS + 1)).is_err());
        assert!(Matcher::new(&"a".repeat(MAX_SEARCH_CHARS))
            .unwrap()
            .is_some());
    }

    #[test]
    fn where_it_matched_and_an_excerpt_when_not_the_title() {
        let organizer = person(Some("Mira Holt"), Some("mira@example.com"));
        let ada = person(Some("Ada Review"), Some("ada@example.com"));
        let details = Details {
            description: "Bring the car in for the annual review of tyres and brakes.".into(),
            ..Details::default()
        };
        let r = RowText::of("Car Service", "Garage", &details);
        let got = m("review").matches(&r).unwrap();
        assert_eq!(got.matched, [SearchField::Notes]);
        assert_eq!(
            got.excerpt.as_deref(),
            Some("…car in for the annual review of tyres and brakes.")
        );
        // A person: their line.
        let r = RowText {
            people: vec![&organizer, &ada],
            ..row("Planning", "", "")
        };
        let got = m("mira").matches(&r).unwrap();
        assert_eq!(got.matched, [SearchField::People]);
        assert_eq!(got.excerpt.as_deref(), Some("Mira Holt <mira@example.com>"));
        // The title matched: no excerpt, every field that matched named.
        let details = Details {
            description: "the review".into(),
            ..Details::default()
        };
        let mut r = RowText::of("Review", "Review Room", &details);
        r.people = vec![&ada];
        let got = m("review").matches(&r).unwrap();
        assert_eq!(
            got.matched,
            [
                SearchField::Title,
                SearchField::Place,
                SearchField::Notes,
                SearchField::People
            ]
        );
        assert_eq!(got.excerpt, None);
    }

    #[test]
    fn a_word_is_found_within_one_person() {
        let a = person(Some("Dana"), None);
        let b = person(Some("Reyes"), None);
        let r = RowText {
            people: vec![&a, &b],
            ..row("x", "", "")
        };
        // Two words, each in its own person: both found.
        assert!(m("dana reyes").matches(&r).is_some());
    }

    #[test]
    fn a_long_excerpt_is_capped() {
        let long = format!("review {}", "x".repeat(400));
        let got = m("review").notes_excerpt(&long).unwrap();
        assert_eq!(got.chars().count(), MAX_EXCERPT_CHARS);
        assert!(got.ends_with('…'));
    }
}
