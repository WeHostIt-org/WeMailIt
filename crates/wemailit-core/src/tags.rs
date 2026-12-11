//! Tags on mail (design/mockups/tags.html).
//!
//! A tag is an IMAP keyword on each message (D1): other mail programs see it,
//! and it stays with the mail. The host keeps only each person's list of
//! tags: a name, a colour and the tag's **fixed keyword**, made once when the
//! tag is created ([`Keyword::for_name`], D2) and never changed by a rename.
//! The server keeps its list in its own Postgres store; the desktop app keeps
//! its list in the mail store (`tag_list`, [`TagEntry`], the engine's
//! `OwnerHandle::tag_list` and the changes beside it). The two are not
//! synced (D5): both read the keywords on the mail, so a tag made on one
//! side shows under Found In Your Mail on the other.
//!
//! Security (D2, D22): a keyword never comes from a caller as text. The host
//! looks the keyword up in the person's own list by the tag's id, and
//! [`Keyword::new`] checks it again before it can reach an IMAP command: an
//! atom of at most [`MAX_KEYWORD_BYTES`] bytes of a small character set, never
//! a system flag (`\...`) and never one of the marks other programs use for
//! something else (`$Forwarded`, `$Junk`, ...). The only keywords starting
//! with `$` that are tags are the five common labels `$label1` to `$label5`
//! (D3).

use serde::{Deserialize, Serialize};

use crate::model::{AccountId, FolderId, MessageId};

/// The most bytes of a tag's keyword (Dovecot's default keyword length; D2).
pub const MAX_KEYWORD_BYTES: usize = 50;

/// The most tags in a person's list (D7).
pub const MAX_TAGS: usize = 20;

/// The most rows a person's tag list may hold, listed and removed together
/// (security review M1): removed tags are kept for 30 days (D16), so
/// without this a person could pile up rows by creating and removing within
/// that time. A create or adopt that would add a row over it is refused;
/// bringing back a removed row is not (it adds none). Rows deleted after
/// their 30 days stop counting.
pub const MAX_TAG_ROWS: usize = 200;

/// The most characters of a tag's name (D7).
pub const MAX_TAG_NAME_CHARS: usize = 40;

/// How long a tag removed from the list is kept under Recently Removed, in
/// seconds (30 days; D16). After that the host deletes its list entry (the
/// owner's decision); the mail keeps the keyword.
pub const RECENTLY_REMOVED_SECONDS: i64 = 30 * 24 * 60 * 60;

/// The reason a tag change is refused in a folder the mail server opens
/// read-only: the approved wording of the tag menu's Read-Only Folder state
/// (design/mockups/tags.html), word for word the web client's.
pub const READ_ONLY_FOLDER: &str = "This folder is read-only, so tags cannot be changed here.";

/// One of the six tag colours (D6): design tokens `--tag-<name>-bg/fg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagColor {
    /// Cyan.
    Cyan,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Amber.
    Amber,
    /// Pink.
    Pink,
    /// Grey.
    Grey,
}

impl TagColor {
    /// Every colour, in the order a new tag takes them.
    pub const ALL: [TagColor; 6] = [
        TagColor::Cyan,
        TagColor::Green,
        TagColor::Blue,
        TagColor::Amber,
        TagColor::Pink,
        TagColor::Grey,
    ];

    /// The colour's name as stored and sent.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cyan => "cyan",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Amber => "amber",
            Self::Pink => "pink",
            Self::Grey => "grey",
        }
    }

    /// The colour of a stored or sent name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }

    /// The colour a new tag gets: the first one fewest tags of `used` have.
    pub fn next(used: &[TagColor]) -> Self {
        Self::ALL
            .into_iter()
            .min_by_key(|c| used.iter().filter(|u| *u == c).count())
            .unwrap_or(Self::Cyan)
    }
}

/// One of the five common tags (D3): the labels Thunderbird and SOGo know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommonTag {
    /// The keyword (`$label1` to `$label5`).
    pub keyword: &'static str,
    /// The name WeMailIt gives it.
    pub name: &'static str,
    /// Its colour from WeMailIt's palette (red is kept for errors).
    pub color: TagColor,
}

/// The five common tags, in label order (D3).
pub const COMMON_TAGS: [CommonTag; 5] = [
    CommonTag {
        keyword: "$label1",
        name: "Important",
        color: TagColor::Pink,
    },
    CommonTag {
        keyword: "$label2",
        name: "Work",
        color: TagColor::Amber,
    },
    CommonTag {
        keyword: "$label3",
        name: "Personal",
        color: TagColor::Green,
    },
    CommonTag {
        keyword: "$label4",
        name: "To Do",
        color: TagColor::Blue,
    },
    CommonTag {
        keyword: "$label5",
        name: "Later",
        color: TagColor::Grey,
    },
];

/// Keywords that mark something other than a tag (D4): never a tag, never
/// listed under Found In Your Mail. Compared without case.
const SYSTEM_KEYWORDS: &[&str] = &[
    "$forwarded",
    "$junk",
    "$notjunk",
    "junk",
    "nonjunk",
    "notjunk",
    "$mdnsent",
    "$phishing",
    "$submitpending",
    "$submitted",
    "$mailflagbit0",
    "$mailflagbit1",
    "$mailflagbit2",
    // Snooze's own mark (design/mockups/send-later-snooze.html D20).
    "$wemailitsnoozed",
];

/// Whether `keyword` is a system flag or a mark other programs use for
/// something else (D4).
pub fn is_system_keyword(keyword: &str) -> bool {
    keyword.starts_with('\\')
        || SYSTEM_KEYWORDS
            .iter()
            .any(|s| s.eq_ignore_ascii_case(keyword))
}

/// Whether a byte may be part of a tag keyword: printable US-ASCII without
/// the characters IMAP gives a meaning (`( ) { } % * " \ [ ]`) and without a
/// space.
const fn keyword_byte(b: u8) -> bool {
    matches!(b, 0x21..=0x7e)
        && !matches!(
            b,
            b'(' | b')' | b'{' | b'}' | b'%' | b'*' | b'"' | b'\\' | b'[' | b']'
        )
}

/// Why a text is not a tag keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordProblem {
    /// Empty.
    Empty,
    /// Longer than [`MAX_KEYWORD_BYTES`].
    TooLong,
    /// Holds a character a keyword cannot have.
    NotAnAtom,
    /// A system flag, a mark that is not a tag, or a `$` keyword other than
    /// `$label1` to `$label5`.
    NotATag,
}

impl std::fmt::Display for KeywordProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "the keyword is empty",
            Self::TooLong => "the keyword is too long",
            Self::NotAnAtom => "the keyword has a character IMAP keywords cannot have",
            Self::NotATag => "the keyword is a mark that is not a tag",
        })
    }
}

impl std::error::Error for KeywordProblem {}

/// A checked tag keyword: the only way a keyword reaches an IMAP command.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Keyword(String);

impl Keyword {
    /// Checks `text` as a tag keyword (see the module docs).
    ///
    /// # Errors
    ///
    /// Why it is not one.
    pub fn new(text: &str) -> Result<Self, KeywordProblem> {
        if text.is_empty() {
            return Err(KeywordProblem::Empty);
        }
        if text.len() > MAX_KEYWORD_BYTES {
            return Err(KeywordProblem::TooLong);
        }
        if !text.bytes().all(keyword_byte) {
            return Err(KeywordProblem::NotAnAtom);
        }
        if is_system_keyword(text) {
            return Err(KeywordProblem::NotATag);
        }
        if text.starts_with('$')
            && !COMMON_TAGS
                .iter()
                .any(|c| c.keyword.eq_ignore_ascii_case(text))
        {
            return Err(KeywordProblem::NotATag);
        }
        Ok(Self(text.to_owned()))
    }

    /// Snooze's own mark [`crate::later::SNOOZED_KEYWORD`] (D20): a keyword
    /// that is never a tag, set only by the engine.
    pub(crate) fn snoozed_mark() -> Self {
        Self(crate::later::SNOOZED_KEYWORD.to_owned())
    }

    /// The keyword's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The keyword a new tag called `name` gets (D2), the way Thunderbird
    /// makes its tag keys: lower case; letters and digits of US-ASCII kept;
    /// every other US-ASCII character (a space, punctuation) as `_`; other
    /// letters as IMAP modified UTF-7; at most [`MAX_KEYWORD_BYTES`] bytes
    /// (a longer name is shortened in the keyword only). When `taken` says a
    /// keyword is in use already (compare without case), `_2`, `_3` and so on
    /// is added. Never starts with `$` or `\`. Every keyword it gives has
    /// passed [`Keyword::new`] and `taken`; `None` when `_2` to `_9999` are
    /// all taken (not reachable within [`MAX_TAG_ROWS`]), so the host refuses
    /// the name instead of guessing.
    pub fn for_name(name: &str, taken: impl Fn(&str) -> bool) -> Option<Self> {
        let pieces = pieces_of(name.trim());
        let base = joined(&pieces, MAX_KEYWORD_BYTES);
        let base = if base.is_empty() {
            "tag".to_owned()
        } else {
            base
        };
        if !taken(&base) {
            if let Ok(k) = Self::new(&base) {
                return Some(k);
            }
        }
        let mut stem_for = (0, String::new());
        for n in 2u32..10_000 {
            let suffix = format!("_{n}");
            // The stem changes only when the suffix gets longer.
            if stem_for.0 != suffix.len() {
                let mut stem = joined(&pieces, MAX_KEYWORD_BYTES - suffix.len());
                if stem.is_empty() {
                    stem.push_str("tag");
                }
                stem_for = (suffix.len(), stem);
            }
            let candidate = format!("{}{suffix}", stem_for.1);
            if !taken(&candidate) {
                if let Ok(k) = Self::new(&candidate) {
                    return Some(k);
                }
            }
        }
        None
    }
}

impl std::fmt::Display for Keyword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A piece of a keyword made from a name: one US-ASCII character, or a run
/// of other characters (written as one modified UTF-7 sequence).
enum Piece {
    Ascii(char),
    Run(Vec<char>),
}

fn pieces_of(name: &str) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii() {
            out.push(Piece::Ascii(if c.is_ascii_alphanumeric() {
                c
            } else {
                '_'
            }));
        } else if c.is_control() {
            out.push(Piece::Ascii('_'));
        } else if let Some(Piece::Run(run)) = out.last_mut() {
            run.push(c);
        } else {
            out.push(Piece::Run(vec![c]));
        }
    }
    out
}

/// The pieces written out, at most `max` bytes, never cutting a piece (a
/// run that does not fit is shortened by whole characters).
fn joined(pieces: &[Piece], max: usize) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Ascii(c) => {
                if out.len() + 1 > max {
                    break;
                }
                out.push(*c);
            }
            Piece::Run(run) => {
                let mut n = run.len();
                let mut encoded = crate::imap::utf7::encode_run(&run.iter().collect::<String>());
                while n > 0 && out.len() + encoded.len() > max {
                    n -= 1;
                    encoded = crate::imap::utf7::encode_run(&run[..n].iter().collect::<String>());
                }
                if n == 0 {
                    break;
                }
                out.push_str(&encoded);
                if n < run.len() {
                    break;
                }
            }
        }
    }
    out
}

/// Why a tag name cannot be used (D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagNameProblem {
    /// Empty (after trimming).
    Empty,
    /// More than [`MAX_TAG_NAME_CHARS`] characters (it has this many).
    TooLong(usize),
    /// Holds a line break or another control character.
    Control,
}

/// Checks a tag name (D7): trimmed, 1 to [`MAX_TAG_NAME_CHARS`] characters
/// in any language, without line breaks or control characters. Uniqueness
/// (ignoring case) is the host's to check against the person's list.
///
/// # Errors
///
/// Why it cannot be used.
pub fn check_tag_name(name: &str) -> Result<String, TagNameProblem> {
    let name = name.trim();
    if name.is_empty() {
        return Err(TagNameProblem::Empty);
    }
    if name.chars().any(not_in_a_name) {
        return Err(TagNameProblem::Control);
    }
    let n = name.chars().count();
    if n > MAX_TAG_NAME_CHARS {
        return Err(TagNameProblem::TooLong(n));
    }
    Ok(name.to_owned())
}

/// A character a tag name never holds: a control character, a line or
/// paragraph separator, or an invisible mark that changes the direction of
/// the text around it (U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069),
/// which could make a name show as something else.
pub fn not_in_a_name(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{85}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Two tag names are the same tag name: equal ignoring case (D7).
pub fn same_tag_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The name a keyword found in the mail gets when it is added to the list
/// (D4): a common label's name, otherwise the keyword with modified UTF-7
/// decoded and `_` shown as a space, shortened to [`MAX_TAG_NAME_CHARS`]
/// characters. Always a valid tag name.
pub fn name_for_keyword(keyword: &Keyword) -> String {
    if let Some(c) = COMMON_TAGS
        .iter()
        .find(|c| c.keyword.eq_ignore_ascii_case(keyword.as_str()))
    {
        return c.name.to_owned();
    }
    let decoded = crate::imap::utf7::decode(keyword.as_str()).replace('_', " ");
    let cleaned: String = decoded
        .chars()
        .filter(|c| !not_in_a_name(*c))
        .take(MAX_TAG_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        keyword.as_str().chars().take(MAX_TAG_NAME_CHARS).collect()
    } else {
        cleaned.to_owned()
    }
}

/// Put a tag on messages, or take it off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordChange {
    /// The tag's keyword, from the person's own list.
    pub keyword: Keyword,
    /// `true` puts it on, `false` takes it off.
    pub add: bool,
}

/// What a folder's mail server said about keeping keywords (D8), as last
/// seen when WeMailIt opened the folder read-write (`SELECT`): to change
/// tags or other mail, or to sync it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeywordRules {
    /// The server opened the folder read-only (`[READ-ONLY]` on `SELECT`):
    /// no tag can be put on or taken off there (the tag list's Read-Only
    /// Folder state).
    pub read_only: bool,
    /// New keywords are kept (`PERMANENTFLAGS` has `\*`, or the server sent
    /// no `PERMANENTFLAGS` at all).
    pub any_new: bool,
    /// The keywords the folder keeps already (those `PERMANENTFLAGS` lists),
    /// at most 200.
    pub keywords: Vec<String>,
}

impl KeywordRules {
    /// Whether the folder keeps `keyword` (what `PERMANENTFLAGS` says; a
    /// read-only folder is refused as a whole, see [`Self::read_only`]).
    pub fn accepts(&self, keyword: &str) -> bool {
        self.any_new
            || self
                .keywords
                .iter()
                .any(|k| k.eq_ignore_ascii_case(keyword))
    }

    /// Whether the folder limits tags at all: read-only, or keeping no new
    /// keywords.
    pub fn limits_tags(&self) -> bool {
        self.read_only || !self.any_new
    }
}

/// How much of the person's mail carries one keyword, in every folder
/// except Junk and Trash (D9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeywordCount {
    /// The keyword as one of the messages has it.
    pub keyword: String,
    /// Conversations with a message that has it.
    pub conversations: u32,
    /// Messages that have it.
    pub messages: u32,
}

/// The messages of one folder that carry a keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeywordFolder {
    /// The folder.
    pub folder: FolderId,
    /// Its account.
    pub account: AccountId,
    /// The messages, in id order.
    pub messages: Vec<MessageId>,
}

/// Where a keyword is, in every folder except Trash (for taking a tag off all
/// mail when it is removed from the list, D16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeywordPlaces {
    /// Folder by folder.
    pub folders: Vec<KeywordFolder>,
    /// Conversations in all.
    pub conversations: u32,
    /// Messages in all.
    pub messages: u32,
    /// More messages carry it than are listed (at most
    /// [`MAX_KEYWORD_PLACES`] are).
    pub more: bool,
}

/// The most messages [`KeywordPlaces`] lists.
pub const MAX_KEYWORD_PLACES: usize = 10_000;

/// One tag of a person's list kept in the mail store (the desktop app's list,
/// D5): its row in `tag_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagEntry {
    /// The row's id (what the window sends).
    pub id: i64,
    /// The name (1 to [`MAX_TAG_NAME_CHARS`] characters).
    pub name: String,
    /// The colour.
    pub color: TagColor,
    /// The fixed IMAP keyword (D2).
    pub keyword: String,
    /// When it was removed from the list (`None` while listed).
    pub removed_at: Option<i64>,
}

/// Why a change to a person's tag list was not made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum TagRefusal {
    /// The list holds [`MAX_TAGS`] tags already.
    Full,
    /// Another listed tag has this name (ignoring case): its name as listed.
    NameTaken(String),
    /// No such tag of the person (or, for Restore, removed too long ago).
    NotFound,
    /// The keyword is a tag of the list already.
    AlreadyListed,
    /// A new row would pass [`MAX_TAG_ROWS`] (removed tags count too), or no
    /// free keyword could be made for the name.
    TooManyRows,
    /// Adopt: the keyword is on none of the person's stored mail (outside
    /// Junk and Trash), or it cannot be a tag.
    NotOnMail,
}

/// What a change to the tag list gives: the tag, or why it was not made.
pub type TagChange = std::result::Result<TagEntry, TagRefusal>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_are_checked_atoms() {
        for ok in [
            "finance",
            "project_harbor",
            "$label1",
            "$Label5",
            "todo",
            "a&APw-b",
            "x.y-z",
        ] {
            assert_eq!(Keyword::new(ok).unwrap().as_str(), ok);
        }
        assert_eq!(Keyword::new(""), Err(KeywordProblem::Empty));
        assert_eq!(Keyword::new(&"a".repeat(51)), Err(KeywordProblem::TooLong));
        for bad in [
            "a b", "a)", "(a", "a\r\nb", "a\"", "a\\", "a*", "a%", "a{1}", "a]", "a[", "ä", "a\0",
            "x\tb",
        ] {
            assert_eq!(Keyword::new(bad), Err(KeywordProblem::NotAnAtom), "{bad:?}");
        }
        for bad in [
            "\\Seen",
            "\\Deleted",
            "$Forwarded",
            "$JUNK",
            "$NotJunk",
            "Junk",
            "NonJunk",
            "$MDNSent",
            "$Phishing",
            "$label6",
            "$Important",
            "$Submitted",
            "$MailFlagBit1",
        ] {
            assert!(Keyword::new(bad).is_err(), "{bad:?}");
        }
    }

    fn for_name(name: &str, taken: impl Fn(&str) -> bool) -> Keyword {
        Keyword::for_name(name, taken).expect("a keyword")
    }

    #[test]
    fn every_number_taken_gives_no_keyword() {
        assert_eq!(Keyword::for_name("Finance", |_| true), None);
        // The numbers are tried in order and each one is checked.
        let k = Keyword::for_name("Finance", |k| k != "finance_9999");
        assert_eq!(k.map(|k| k.0), Some("finance_9999".to_owned()));
    }

    #[test]
    fn direction_marks_are_not_in_names() {
        for c in [
            '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
            '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            assert_eq!(
                check_tag_name(&format!("ab{c}cd")),
                Err(TagNameProblem::Control),
                "{c:?}"
            );
        }
        // A keyword that decodes to them gets a name without them.
        let k = Keyword::new("a&IC4-b&IGY-c").unwrap();
        let name = name_for_keyword(&k);
        assert_eq!(name, "abc");
        assert!(check_tag_name(&name).is_ok());
    }

    #[test]
    fn a_name_becomes_a_thunderbird_style_keyword() {
        let none = |_: &str| false;
        assert_eq!(for_name("Finance", none).as_str(), "finance");
        assert_eq!(for_name("Project Harbor", none).as_str(), "project_harbor");
        assert_eq!(
            for_name("Waiting For Reply", none).as_str(),
            "waiting_for_reply"
        );
        assert_eq!(for_name("$Money (2026)", none).as_str(), "_money__2026_");
        assert_eq!(for_name("Entwürfe", none).as_str(), "entw&APw-rfe");
        assert_eq!(for_name("台北", none).as_str(), "&U,BTFw-");
        assert_eq!(for_name("Ünïcode", none).as_str(), "&APw-n&AO8-code");
        // Never longer than 50 bytes, never a cut UTF-7 run.
        let long = for_name(&"日本語".repeat(14), none);
        assert!(long.as_str().len() <= MAX_KEYWORD_BYTES);
        assert!(long.as_str().starts_with('&') && long.as_str().ends_with('-'));
        let ascii = for_name(&"words ".repeat(10), none);
        assert_eq!(ascii.as_str().len(), MAX_KEYWORD_BYTES);
        // Whatever the name, the result is a keyword.
        for name in [
            "\\Seen",
            "$Junk",
            "Junk",
            "a\u{7}b",
            "   x   ",
            "(*)",
            "\"quoted\"",
        ] {
            let k = for_name(name, none);
            assert!(Keyword::new(k.as_str()).is_ok(), "{name:?} gave {k}");
        }
    }

    #[test]
    fn a_taken_keyword_gets_a_number() {
        let taken = ["finance", "finance_2"];
        let k = for_name("Finance", |k| {
            taken.iter().any(|t| t.eq_ignore_ascii_case(k))
        });
        assert_eq!(k.as_str(), "finance_3");
        let long = "x".repeat(60);
        let first = for_name(&long, |_| false);
        let second = for_name(&long, |k| k == first.as_str());
        assert_eq!(second.as_str().len(), MAX_KEYWORD_BYTES);
        assert!(second.as_str().ends_with("_2"));
        // "Junk" as a name is not the junk mark.
        assert_eq!(for_name("Junk", |_| false).as_str(), "junk_2");
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(check_tag_name("  Finance  "), Ok("Finance".into()));
        assert_eq!(check_tag_name(" "), Err(TagNameProblem::Empty));
        assert_eq!(check_tag_name("a\nb"), Err(TagNameProblem::Control));
        assert_eq!(check_tag_name("a\u{2028}b"), Err(TagNameProblem::Control));
        assert_eq!(check_tag_name(&"é".repeat(40)), Ok("é".repeat(40)));
        assert_eq!(
            check_tag_name(&"é".repeat(41)),
            Err(TagNameProblem::TooLong(41))
        );
        assert!(same_tag_name("finance", " FINANCE"));
        assert!(same_tag_name("Ärger", "ärger"));
    }

    #[test]
    fn colours_and_common_tags() {
        for c in TagColor::ALL {
            assert_eq!(TagColor::parse(c.as_str()), Some(c));
        }
        assert_eq!(TagColor::parse("red"), None);
        assert_eq!(TagColor::next(&[]), TagColor::Cyan);
        assert_eq!(TagColor::next(&[TagColor::Cyan]), TagColor::Green);
        for c in COMMON_TAGS {
            assert!(Keyword::new(c.keyword).is_ok());
            assert!(check_tag_name(c.name).is_ok());
        }
        let rules = KeywordRules {
            read_only: false,
            any_new: false,
            keywords: vec!["Finance".into()],
        };
        assert!(rules.accepts("finance"));
        assert!(!rules.accepts("legal"));
        assert!(rules.limits_tags());
        let open = KeywordRules {
            read_only: false,
            any_new: true,
            keywords: Vec::new(),
        };
        assert!(!open.limits_tags());
        assert!(KeywordRules {
            read_only: true,
            ..open
        }
        .limits_tags());
    }

    #[test]
    fn a_found_keyword_gets_a_readable_name() {
        let name = |k: &str| name_for_keyword(&Keyword::new(k).unwrap());
        assert_eq!(name("$Label4"), "To Do");
        assert_eq!(name("project_harbor"), "project harbor");
        assert_eq!(name("entw&APw-rfe"), "entwürfe");
        assert_eq!(name("___"), "___");
        let long = name(&"x".repeat(50));
        assert_eq!(long.chars().count(), MAX_TAG_NAME_CHARS);
        for k in ["a&AAo-b", "&AAc-", "x"] {
            assert!(check_tag_name(&name(k)).is_ok(), "{k}");
        }
    }
}
