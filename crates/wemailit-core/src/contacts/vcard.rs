//! Reading vCard 3.0 (RFC 2426) and 4.0 (RFC 6350) for showing contacts.
//!
//! This module only reads (changes are written line by line by
//! [`super::edit`]), and the stored item stays exactly as the server sent it ([`crate::dav::DavItem::raw`]). The
//! reader is written for hostile input:
//!
//! - Lines are unfolded on bytes (a fold may split a UTF-8 sequence), then
//!   the whole card must be UTF-8; anything else is
//!   [`Unreadable::Encoding`]. A `CHARSET` other than UTF-8 and
//!   quoted-printable values (vCard 2.1) are not decoded: those properties
//!   are counted as fields WeMailIt cannot show, and a 2.1 card carries
//!   [`CardProblem::OldVersion`].
//! - A card inside a card (2.1's `AGENT`) is [`Unreadable::Nested`]; more
//!   than [`MAX_LINES`] lines is [`Unreadable::TooLong`]; the input is at
//!   most [`crate::dav::MAX_ITEM_BYTES`] already.
//! - Every text is cleaned ([`clean_line`], [`clean_multiline`]): control
//!   characters and invisible or direction-changing format characters are
//!   removed, and each value is cut to a fixed length. Repeating fields keep
//!   at most [`MAX_ENTRIES`] entries.
//! - Email addresses must pass the composer's own address check, websites
//!   must be `http`/`https` with a host and no user name, and a phone number
//!   gets a dialable form only when it is digits (with `+` and separators);
//!   everything else is counted, never turned into a link.
//! - A photo is decoded only when asked for ([`read_card`] with `photo`):
//!   inline only (base64 or a `data:` address; a web address is never
//!   fetched), at most [`MAX_PHOTO_BYTES`], PNG, JPEG, GIF or WebP by its
//!   bytes (never SVG), and a size the picture checks of mail accept.
//!
//! - SOGo's own lists (`BEGIN:VLIST`, `text/x-vlist`) are read by the same
//!   rules ([`read_card`] chooses by the first line): a list whose `CARD`
//!   lines name member cards by file name ([`CardMember::Reference`]).
//!
//! Nothing here panics on any input: slicing is by checked positions only.

use std::collections::HashMap;

use base64::Engine as _;

use crate::compose::encode::check_address;

/// Most logical lines in one card.
pub const MAX_LINES: usize = 20_000;
/// Most entries kept per repeating field (emails, phones, addresses,
/// websites); the rest are counted as fields not shown.
pub const MAX_ENTRIES: usize = 50;
/// Most characters of a one-line value.
pub const MAX_TEXT_CHARS: usize = 1_000;
/// Most characters of a note.
pub const MAX_NOTE_CHARS: usize = 10_000;
/// Most characters of a website address.
pub const MAX_URL_CHARS: usize = 2_048;
/// Most bytes of a photo, decoded.
pub const MAX_PHOTO_BYTES: usize = 1024 * 1024;
/// Most pixels of a photo.
pub const MAX_PHOTO_PIXELS: u64 = 16_000_000;
/// Most fields not shown that are listed as text (the rest are counted).
pub const MAX_UNKNOWN_LISTED: usize = 50;
/// Most characters of one listed field not shown.
pub const MAX_UNKNOWN_CHARS: usize = 300;
/// Most parameters of one property.
const MAX_PARAMS: usize = 32;
/// Most members of a list read (round three); more are counted only.
pub const MAX_MEMBERS: usize = 1_000;
/// Most characters of a `UID` (or a member's `urn:uuid:`) used to find a
/// list's members; a longer one finds nothing.
pub const MAX_UID_CHARS: usize = 255;
/// Most `X-ABLabel` groups read from one card (the rest are not labels).
const MAX_LABELS: usize = 300;
/// Most characters of an `X-ABLabel` value read (it is cut to 60 shown).
const MAX_LABEL_SOURCE_CHARS: usize = 200;

/// The vCard version a card says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardVersion {
    /// 2.1: read as far as safe, never changed.
    V21,
    /// 3.0.
    V3,
    /// 4.0.
    V4,
    /// No or another version: read as 3.0.
    Other,
}

/// Whether a card is a person (or organisation) or a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// A person, organisation or anything that is not a list.
    Individual,
    /// A list (`KIND:group`, or Apple's `X-ADDRESSBOOKSERVER-KIND:group`).
    Group,
}

/// A member of a list (`MEMBER` in vCard 4, Apple's
/// `X-ADDRESSBOOKSERVER-MEMBER` in vCard 3, `CARD` in SOGo's `VLIST`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CardMember {
    /// A card of the list's own address book, by its `UID` ([`uid_key`]).
    Card(String),
    /// A plain email address (`mailto:`), not a card.
    Address(String),
    /// A SOGo list's member (`CARD;EMAIL=…;FN=…:<file name>`): the card of
    /// the list's own address book stored under that file name
    /// ([`file_key`]), and the address and name the list saved with it,
    /// used when that card is gone or cannot be read.
    Reference {
        /// The member card's file name ([`file_key`]).
        file: Option<String>,
        /// The address saved with it, when it passes the composer's check.
        address: Option<String>,
        /// The name saved with it (cleaned, may be empty).
        name: String,
    },
    /// Neither (another kind of address, or one that does not pass the
    /// composer's check): found nowhere.
    Unusable,
}

impl CardMember {
    /// What makes two members the same one (a list naming a member twice
    /// keeps it once): its `UID`, its address (case ignored), its file name
    /// (else its saved address), or for an unusable one the line's value.
    fn same_key(&self, value: &str) -> String {
        match self {
            Self::Card(k) => format!("c:{k}"),
            Self::Address(a) => format!("a:{}", super::address_key(a)),
            Self::Reference {
                file: Some(f),
                address: _,
                name: _,
            } => format!("f:{f}"),
            Self::Reference {
                file: None,
                address,
                name: _,
            } => format!(
                "r:{}",
                address.as_deref().map_or_default(super::address_key)
            ),
            Self::Unusable => format!("u:{}", cut_chars(value.trim(), MAX_TEXT_CHARS)),
        }
    }

    /// The key by which a list editor names this member (the same as two
    /// equal members share): `c:<uid>`, `a:<address>`, `f:<file name>` or
    /// `r:<address>`; `None` for a member found nowhere.
    pub fn key(&self) -> Option<String> {
        match self {
            Self::Unusable => None,
            other => Some(other.same_key("")),
        }
    }
}

/// The key ([`CardMember::key`]) of a list member line: `MEMBER` or
/// `X-ADDRESSBOOKSERVER-MEMBER` of a vCard list, `CARD` of a SOGo list
/// (`vlist`); `None` for another line. A member found nowhere has a key of
/// its own (`u:`), so it is never taken for another.
pub(crate) fn member_line_key(line: &Line<'_>, vlist: bool) -> Option<String> {
    let m = if vlist {
        if line.name != "CARD" {
            return None;
        }
        reference(line)
    } else {
        if !matches!(line.name.as_str(), "MEMBER" | "X-ADDRESSBOOKSERVER-MEMBER") {
            return None;
        }
        member(line.value)
    };
    Some(m.same_key(line.value))
}

/// The email address a member line names, if any: a `mailto:` member, or a
/// SOGo `CARD` line's `EMAIL` (lower case, for comparing).
pub(crate) fn member_line_address(line: &Line<'_>, vlist: bool) -> Option<String> {
    member_line_email(line, vlist).map(|a| a.to_lowercase())
}

/// The email address a member line names, as written (trimmed): a
/// `mailto:` member, or a SOGo `CARD` line's `EMAIL`.
pub(crate) fn member_line_email(line: &Line<'_>, vlist: bool) -> Option<String> {
    let m = if vlist {
        if line.name != "CARD" {
            return None;
        }
        reference(line)
    } else {
        if !matches!(line.name.as_str(), "MEMBER" | "X-ADDRESSBOOKSERVER-MEMBER") {
            return None;
        }
        member(line.value)
    };
    match m {
        CardMember::Address(a)
        | CardMember::Reference {
            address: Some(a), ..
        } => Some(a.trim().to_owned()),
        _ => None,
    }
}

/// Keeps a list's members: each once (also past the cap, so the count holds
/// no duplicates), at most [`MAX_MEMBERS`], the rest only counted.
#[derive(Default)]
struct Members {
    seen: std::collections::HashSet<String>,
}

impl Members {
    /// Adds `m` (read from the line value `value`) to `card` unless it is
    /// there already.
    fn add(&mut self, card: &mut Card, m: CardMember, value: &str) {
        if !self.seen.insert(m.same_key(value)) {
            return;
        }
        card.member_count = card.member_count.saturating_add(1);
        if card.members.len() < MAX_MEMBERS {
            card.members.push(m);
        }
    }
}

/// Why a card cannot be read at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// It does not start with `BEGIN:VCARD` (or SOGo's `BEGIN:VLIST`).
    NotVCard,
    /// Its bytes are not UTF-8.
    Encoding,
    /// A card inside the card.
    Nested,
    /// More than [`MAX_LINES`] lines.
    TooLong,
}

/// Something about a readable card that limits what is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardProblem {
    /// vCard 2.1: quoted-printable and other old encodings are not decoded.
    OldVersion,
}

/// The label of an email address, phone number or postal address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelKind {
    /// Work.
    Work,
    /// Home.
    Home,
    /// Mobile (phones).
    Mobile,
    /// Fax (phones).
    Fax,
    /// Other, or none given.
    Other,
    /// A label of the card's own ([`Label::custom`]).
    Custom,
}

impl LabelKind {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            LabelKind::Work => "work",
            LabelKind::Home => "home",
            LabelKind::Mobile => "mobile",
            LabelKind::Fax => "fax",
            LabelKind::Other => "other",
            LabelKind::Custom => "custom",
        }
    }

    /// The kind named `name` ([`Self::as_str`]); anything else is
    /// [`LabelKind::Other`].
    pub fn parse(name: &str) -> Self {
        match name {
            "work" => LabelKind::Work,
            "home" => LabelKind::Home,
            "mobile" => LabelKind::Mobile,
            "fax" => LabelKind::Fax,
            "custom" => LabelKind::Custom,
            _ => LabelKind::Other,
        }
    }
}

/// A label: one of the fixed ones, or the card's own text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Label {
    /// The kind.
    pub kind: LabelKind,
    /// The card's own label (Apple's `X-ABLabel`), cleaned, for
    /// [`LabelKind::Custom`].
    pub custom: Option<String>,
}

impl Label {
    fn of(kind: LabelKind) -> Self {
        Self { kind, custom: None }
    }
}

/// An email address of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardEmail {
    /// The label.
    pub label: Label,
    /// The address, as the composer's check accepts it.
    pub address: String,
}

/// A phone number of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardPhone {
    /// The label.
    pub label: Label,
    /// The number as written (cleaned text).
    pub text: String,
    /// The number for `tel:` and `sms:`: an optional leading `+` and 3 to 20
    /// digits, when the text is only digits and `+ ( ) - . /` and spaces.
    pub dial: Option<String>,
}

/// A postal address of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAddress {
    /// The label.
    pub label: Label,
    /// Street lines (post office box and extended address included).
    pub street: String,
    /// City.
    pub locality: String,
    /// Region or state.
    pub region: String,
    /// Postal code.
    pub code: String,
    /// Country.
    pub country: String,
}

/// A birthday; the year is optional, as vCard allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Birthday {
    /// The year, if the card gives one.
    pub year: Option<u16>,
    /// 1 to 12.
    pub month: u8,
    /// 1 to the days of the month.
    pub day: u8,
}

/// A photo that passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Photo {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`, from the bytes.
    pub mime: &'static str,
    /// The decoded picture.
    pub bytes: Vec<u8>,
}

/// Why a card's photo is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoProblem {
    /// Given as a web address: never fetched.
    Remote,
    /// Over [`MAX_PHOTO_BYTES`].
    TooLarge,
    /// Not PNG, JPEG, GIF or WebP by its bytes, or a size the checks refuse.
    NotPicture,
    /// Not decodable (bad base64, unknown encoding).
    Unreadable,
}

/// The name parts of `N`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameParts {
    /// Family name.
    pub family: String,
    /// Given name.
    pub given: String,
    /// Middle names.
    pub additional: String,
    /// Honorific prefixes.
    pub prefix: String,
    /// Honorific suffixes.
    pub suffix: String,
}

/// What WeMailIt reads of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The version it says it is.
    pub version: CardVersion,
    /// Person or list.
    pub kind: CardKind,
    /// What limits what is shown, if anything.
    pub problem: Option<CardProblem>,
    /// `FN`.
    pub formatted_name: String,
    /// `N`.
    pub name: NameParts,
    /// `NICKNAME` (the first).
    pub nickname: String,
    /// `ORG` (the organisation).
    pub company: String,
    /// `TITLE`.
    pub title: String,
    /// `EMAIL`, the preferred one first.
    pub emails: Vec<CardEmail>,
    /// `TEL`, the preferred one first.
    pub phones: Vec<CardPhone>,
    /// `ADR`.
    pub addresses: Vec<CardAddress>,
    /// `BDAY`.
    pub birthday: Option<Birthday>,
    /// `URL`s that are `http`/`https`.
    pub websites: Vec<String>,
    /// `NOTE` (the first; another is counted as not shown).
    pub note: String,
    /// Whether the card has a `PHOTO` property at all.
    pub has_photo: bool,
    /// The photo, when asked for and it passed the checks.
    pub photo: Option<Photo>,
    /// Why the photo is not shown, when asked for and it has one.
    pub photo_problem: Option<PhotoProblem>,
    /// How many fields WeMailIt cannot show (kept untouched in the item),
    /// a second `FN`, `N`, `NICKNAME`, `ORG`, `TITLE`, `NOTE` or `BDAY`
    /// included.
    pub unknown_count: u32,
    /// Their property names (never values), each once, at most
    /// [`MAX_UNKNOWN_LISTED`]; lines that are not content lines are counted
    /// only.
    pub unknown: Vec<String>,
    /// The card's `UID` as a list finds it ([`uid_key`]), if usable.
    pub uid_key: Option<String>,
    /// A list's members, each once, in the card's order, at most
    /// [`MAX_MEMBERS`] (empty for a person).
    pub members: Vec<CardMember>,
    /// How many members a list has (also those past [`MAX_MEMBERS`]).
    pub member_count: u32,
}

/// The form of a `UID`, or of a member's `urn:uuid:`, by which a list finds
/// its members: unescaped, `urn:uuid:` dropped, trimmed, ASCII lower case;
/// `None` when empty, over [`MAX_UID_CHARS`], or holding white space or a
/// hidden character.
pub fn uid_key(value: &str) -> Option<String> {
    let text = unescape(value);
    let text = text.trim();
    let text = text
        .get(..9)
        .filter(|p| p.eq_ignore_ascii_case("urn:uuid:"))
        .and_then(|_| text.get(9..))
        .unwrap_or(text)
        .trim();
    if text.is_empty()
        || text.chars().count() > MAX_UID_CHARS
        || text.chars().any(|c| c.is_whitespace() || is_hidden_char(c))
    {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// A member line's value as a [`CardMember`]: `mailto:` (percent-decoded,
/// without a `?` part) is a plain address when it passes the composer's
/// check; anything else is a card's `UID` ([`uid_key`]).
fn member(value: &str) -> CardMember {
    let text = value.trim();
    let mailto = text
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("mailto:"))
        .and_then(|_| text.get(7..));
    if let Some(rest) = mailto {
        let rest = rest.split('?').next().unwrap_or_default();
        let decoded = super::percent_decode(rest);
        let address = decoded.as_deref().unwrap_or(rest).trim();
        return if usable_address(address) {
            CardMember::Address(address.to_owned())
        } else {
            CardMember::Unusable
        };
    }
    uid_key(text).map_or(CardMember::Unusable, CardMember::Card)
}

/// The form of an item's file name (the last part of its address, or a
/// SOGo list's `CARD` value) by which a SOGo list finds its members:
/// percent-decoded (when that gives UTF-8), trimmed, ASCII lower case;
/// `None` when empty, over [`MAX_UID_CHARS`], or holding white space or a
/// hidden character.
pub fn file_key(value: &str) -> Option<String> {
    let last = value.trim().rsplit('/').next().unwrap_or_default();
    let decoded = super::percent_decode(last);
    let text = decoded.as_deref().unwrap_or(last).trim();
    if text.is_empty()
        || text.chars().count() > MAX_UID_CHARS
        || text.chars().any(|c| c.is_whitespace() || is_hidden_char(c))
    {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// Whether `raw` is a SOGo list (`BEGIN:VLIST`, `text/x-vlist`) rather than
/// a vCard: its first line that is not blank, compared on bytes.
pub fn is_vlist(raw: &[u8]) -> bool {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    raw.split(|&b| b == b'\n')
        .map(<[u8]>::trim_ascii)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.eq_ignore_ascii_case(b"BEGIN:VLIST"))
}

/// The first value of parameter `name` (upper case) as written (not lower
/// cased), its parts joined again when unquoted commas split it.
fn param_text(line: &Line<'_>, name: &str) -> Option<String> {
    line.params
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.values.join(","))
}

/// A SOGo list's `CARD` line as a [`CardMember::Reference`] (or
/// [`CardMember::Unusable`] when it names neither a file nor a usable
/// address).
fn reference(line: &Line<'_>) -> CardMember {
    let file = file_key(&unescape(line.value));
    let address = param_text(line, "EMAIL")
        .map(|a| a.trim().to_owned())
        .filter(|a| usable_address(a));
    let name = param_text(line, "FN").map_or_default(|n| clean_line(&n, MAX_TEXT_CHARS));
    if file.is_none() && address.is_none() {
        return CardMember::Unusable;
    }
    CardMember::Reference {
        file,
        address,
        name,
    }
}

/// The result of reading a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadCard {
    /// Read (perhaps with a problem).
    Card(Box<Card>),
    /// Not readable at all.
    Unreadable(Unreadable),
}

/// One parameter of a property: its upper-case name and its values.
#[derive(Debug)]
pub(crate) struct Param {
    pub(crate) name: String,
    pub(crate) values: Vec<String>,
}

/// One logical (unfolded) content line.
#[derive(Debug)]
pub(crate) struct Line<'a> {
    pub(crate) group: Option<String>,
    /// Upper case.
    pub(crate) name: String,
    pub(crate) params: Vec<Param>,
    pub(crate) value: &'a str,
}

impl Line<'_> {
    /// All values of parameter `name` (upper case), lower-cased; bare 2.1
    /// parameters count as `TYPE`.
    pub(crate) fn param(&self, name: &str) -> Vec<String> {
        self.params
            .iter()
            .filter(|p| p.name == name)
            .flat_map(|p| p.values.iter().map(|v| v.to_ascii_lowercase()))
            .collect()
    }

    /// Whether the value is in an encoding or character set this reader
    /// does not decode (photos are handled on their own).
    pub(crate) fn undecodable(&self) -> bool {
        let charset_bad = self
            .param("CHARSET")
            .iter()
            .any(|c| c != "utf-8" && c != "utf8" && c != "us-ascii");
        let encoding_bad = self
            .param("ENCODING")
            .iter()
            .any(|e| e != "8bit" && e != "7bit");
        charset_bad || encoding_bad
    }

    /// The preference: lower is more preferred (`PREF=1`, or 3.0's
    /// `TYPE=pref`); `u32::MAX` without one.
    fn preference(&self) -> u32 {
        if let Some(n) = self
            .param("PREF")
            .iter()
            .filter_map(|v| v.parse::<u32>().ok())
            .min()
        {
            return n;
        }
        if self.param("TYPE").iter().any(|t| t == "pref") {
            return 1;
        }
        u32::MAX
    }
}

/// Properties read for display.
pub(crate) const SHOWN: &[&str] = &[
    "FN", "N", "NICKNAME", "ORG", "TITLE", "EMAIL", "TEL", "ADR", "BDAY", "URL", "NOTE", "PHOTO",
];

/// Properties that are bookkeeping, neither shown nor counted.
pub(crate) const BOOKKEEPING: &[&str] = &[
    "BEGIN",
    "END",
    "VERSION",
    "PRODID",
    "REV",
    "UID",
    "KIND",
    "X-ADDRESSBOOKSERVER-KIND",
    "MEMBER",
    "X-ADDRESSBOOKSERVER-MEMBER",
    "X-ABLABEL",
    "X-ABUID",
    "CLIENTPIDMAP",
];

/// Whether `c` is removed from every text: control characters, every
/// format character (general category Cf: invisible and direction-changing
/// ones, the soft hyphen, tag characters), variation selectors, and letters
/// that render blank (Hangul fillers, the blank Braille pattern, the object
/// replacement character), all of which could make one name or address look
/// like another.
pub(crate) fn is_hidden_char(c: char) -> bool {
    use icu_properties::props::GeneralCategory as Gc;
    c.is_control()
        || matches!(
            c,
            '\u{034F}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFC}'
                | '\u{E0000}'..='\u{E007F}'
                | '\u{E0100}'..='\u{E01EF}'
        )
        || icu_properties::CodePointMapData::<Gc>::new().get(c) == Gc::Format
}

/// One-line text: hidden characters removed, line breaks and tabs made
/// spaces, runs of spaces made one, trimmed, cut to `max` characters.
pub(crate) fn clean_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut space = false;
    for c in text.chars() {
        let c = if matches!(c, '\n' | '\r' | '\t') || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if is_hidden_char(c) {
            continue;
        }
        if c == ' ' {
            space = !out.is_empty();
            continue;
        }
        if space {
            if count >= max {
                break;
            }
            out.push(' ');
            count += 1;
            space = false;
        }
        if count >= max {
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Text that may have several lines: as [`clean_line`] per line, empty
/// lines kept (at most two in a row), cut to `max` characters.
pub(crate) fn clean_multiline(text: &str, max: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut total = 0usize;
    let mut blank = 0;
    for line in text.split('\n') {
        let cleaned = clean_line(line, max.saturating_sub(total));
        if cleaned.is_empty() {
            blank += 1;
            if blank > 1 || lines.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        total += cleaned.chars().count() + 1;
        lines.push(cleaned);
        if total >= max {
            break;
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// Unfolds `raw` into logical lines (on bytes: a fold may split a UTF-8
/// sequence). A line starting with a space or tab continues the one
/// before; CRLF and bare LF both end a line.
fn unfold(raw: &[u8]) -> Result<Vec<Vec<u8>>, Unreadable> {
    let mut lines: Vec<Vec<u8>> = Vec::new();
    for physical in raw.split(|&b| b == b'\n') {
        let physical = physical.strip_suffix(b"\r").unwrap_or(physical);
        match physical.first() {
            Some(b' ' | b'\t') if !lines.is_empty() => {
                if let (Some(last), Some(rest)) = (lines.last_mut(), physical.get(1..)) {
                    last.extend_from_slice(rest);
                }
            }
            _ => {
                if lines.len() >= MAX_LINES {
                    return Err(Unreadable::TooLong);
                }
                lines.push(physical.to_vec());
            }
        }
    }
    Ok(lines)
}

/// Splits `text` on `sep` outside double quotes.
pub(crate) fn split_unquoted(text: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(text.get(start..i).unwrap_or(""));
            start = i + c.len_utf8();
        }
    }
    parts.push(text.get(start..).unwrap_or(""));
    parts
}

/// A parameter value: quotes removed and RFC 6868's `^n`, `^^`, `^'`.
fn param_value(text: &str) -> String {
    let text = text.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some('^') | None => out.push('^'),
                Some('\'') => out.push('"'),
                Some(other) => {
                    out.push('^');
                    out.push(other);
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses one logical line; `None` when it is not a content line.
pub(crate) fn parse_line(raw: &str) -> Option<Line<'_>> {
    // The name and parameters end at the first colon outside quotes.
    let mut quoted = false;
    let mut colon = None;
    for (i, c) in raw.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ':' && !quoted {
            colon = Some(i);
            break;
        }
    }
    let colon = colon?;
    let head = raw.get(..colon)?;
    let value = raw.get(colon + 1..)?;
    let mut pieces = split_unquoted(head, ';').into_iter();
    let full_name = pieces.next()?.trim();
    let (group, name) = match full_name.rsplit_once('.') {
        Some((g, n)) => (Some(g), n),
        None => (None, full_name),
    };
    let name_ok =
        |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !name_ok(name) || group.is_some_and(|g| !name_ok(g)) {
        return None;
    }
    let mut params = Vec::new();
    for piece in pieces {
        if params.len() >= MAX_PARAMS {
            return None;
        }
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let (pname, pvalue) = match piece.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_uppercase(), Some(v)),
            // vCard 2.1: a bare value is a TYPE.
            None => ("TYPE".to_owned(), Some(piece)),
        };
        // `TYPE` is a list also when quoted (RFC 6350: `TYPE="work,voice"`).
        let list = pname == "TYPE";
        let values = pvalue.map_or_default(|v| {
            split_unquoted(v, ',')
                .into_iter()
                .map(param_value)
                .flat_map(|v| {
                    if list {
                        v.split(',').map(|t| t.trim().to_owned()).collect()
                    } else {
                        vec![v]
                    }
                })
                .filter(|v| !v.is_empty())
                .collect()
        });
        params.push(Param {
            name: pname,
            values,
        });
    }
    Some(Line {
        group: group.map(str::to_ascii_uppercase),
        name: name.to_ascii_uppercase(),
        params,
        value,
    })
}

/// Splits a value on `sep` where it is not escaped with a backslash.
pub(crate) fn split_escaped(value: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == sep {
            parts.push(value.get(start..i).unwrap_or(""));
            start = i + c.len_utf8();
        }
    }
    parts.push(value.get(start..).unwrap_or(""));
    parts
}

/// `text` cut to at most `max` characters.
fn cut_chars(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((i, _)) => text.get(..i).unwrap_or(text),
        None => text,
    }
}

/// A text value with its escapes resolved (`\n`, `\,`, `\;`, `\\`).
pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The components of a structured value (`N`, `ADR`, `ORG`), each with its
/// comma lists joined by `join`.
fn components(value: &str, join: &str) -> Vec<String> {
    split_escaped(value, ';')
        .into_iter()
        .map(|part| {
            split_escaped(part, ',')
                .into_iter()
                .map(unescape)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(join)
        })
        .collect()
}

fn component(parts: &[String], i: usize) -> String {
    parts
        .get(i)
        .map_or_default(|s| clean_line(s, MAX_TEXT_CHARS))
}

/// The label of a property from its `TYPE`s and, for a grouped property, the
/// group's `X-ABLabel`.
fn label_of(line: &Line<'_>, custom: Option<&String>, phone: bool) -> Label {
    if let Some(text) = custom {
        let inner = text
            .strip_prefix("_$!<")
            .and_then(|t| t.strip_suffix(">!$_"))
            .unwrap_or(text);
        let known = match inner.to_ascii_lowercase().as_str() {
            "work" => Some(LabelKind::Work),
            "home" => Some(LabelKind::Home),
            "mobile" | "cell" | "iphone" => Some(LabelKind::Mobile),
            "other" => Some(LabelKind::Other),
            "workfax" | "homefax" | "fax" | "otherfax" => Some(LabelKind::Fax),
            _ => None,
        };
        if let Some(kind) = known {
            return Label::of(kind);
        }
        let cleaned = clean_line(inner, 60);
        if !cleaned.is_empty() {
            return Label {
                kind: LabelKind::Custom,
                custom: Some(cleaned),
            };
        }
    }
    let types = line.param("TYPE");
    let has = |t: &str| types.iter().any(|x| x == t);
    if phone && has("fax") {
        Label::of(LabelKind::Fax)
    } else if phone && (has("cell") || has("mobile") || has("iphone")) {
        Label::of(LabelKind::Mobile)
    } else if has("work") {
        Label::of(LabelKind::Work)
    } else if has("home") {
        Label::of(LabelKind::Home)
    } else {
        Label::of(LabelKind::Other)
    }
}

/// The dialable form of a phone number: an optional leading `+` and 3 to
/// 20 digits, when the text is only digits, spaces and `+ ( ) - . /` (a
/// `+` only first).
pub(crate) fn dial_form(text: &str) -> Option<String> {
    let text = text.trim();
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        match c {
            '0'..='9' => out.push(c),
            '+' if i == 0 => out.push('+'),
            ' ' | '(' | ')' | '-' | '.' | '/' => {}
            _ => return None,
        }
    }
    let digits = out.chars().filter(char::is_ascii_digit).count();
    (3..=20).contains(&digits).then_some(out)
}

/// Whether `address` is usable: the composer's own address check, and no
/// hidden characters.
pub(crate) fn usable_address(address: &str) -> bool {
    !address.chars().any(is_hidden_char)
        && address.chars().count() <= 254
        && check_address("email", address).is_ok()
}

/// An `http`/`https` website address with a host and no user name, in its
/// normalised form; `None` for anything else.
pub(crate) fn website(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > MAX_URL_CHARS
        || text.chars().any(|c| c.is_whitespace() || is_hidden_char(c))
    {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    let out = url.as_str().to_owned();
    (ok && out.chars().count() <= MAX_URL_CHARS).then_some(out)
}

pub(crate) fn days_in(month: u8, year: Option<u16>) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => match year {
            Some(y) if !((y % 4 == 0 && y % 100 != 0) || y % 400 == 0) => 28,
            _ => 29,
        },
        _ => 0,
    }
}

/// A birthday from `BDAY`: `YYYY-MM-DD`, `YYYYMMDD`, `--MMDD`, `--MM-DD`,
/// with or without a time; Apple's `X-APPLE-OMIT-YEAR` drops that year.
fn birthday(line: &Line<'_>) -> Option<Birthday> {
    if line.param("VALUE").iter().any(|v| v == "text") {
        return None;
    }
    let value = line.value.trim();
    let date = value.split('T').next().unwrap_or("");
    let digits: String = date.chars().filter(|c| *c != '-').collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = if date.starts_with("--") {
        (None, digits.as_str())
    } else {
        let year = digits.get(..4)?.parse::<u16>().ok()?;
        (Some(year), digits.get(4..)?)
    };
    if rest.len() != 4 {
        return None;
    }
    let month = rest.get(..2)?.parse::<u8>().ok()?;
    let day = rest.get(2..)?.parse::<u8>().ok()?;
    let omit = line
        .param("X-APPLE-OMIT-YEAR")
        .iter()
        .find_map(|v| v.parse::<u16>().ok());
    let year = year.filter(|y| *y > 0 && Some(*y) != omit);
    let max = days_in(month, year);
    (max > 0 && (1..=max).contains(&day)).then_some(Birthday { year, month, day })
}

/// The picture type of `bytes` by its signature.
pub(crate) fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        Some("image/webp")
    } else {
        None
    }
}

/// Decodes base64 (white space ignored, padding optional), refusing data
/// that would be over [`MAX_PHOTO_BYTES`] before decoding it.
fn decode_base64(text: &str) -> Result<Vec<u8>, PhotoProblem> {
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() / 4 * 3 > MAX_PHOTO_BYTES + 3 {
        return Err(PhotoProblem::TooLarge);
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    engine
        .decode(compact.as_bytes())
        .map_err(|_| PhotoProblem::Unreadable)
}

/// The photo of a `PHOTO` line, checked.
fn photo(line: &Line<'_>) -> Result<Photo, PhotoProblem> {
    let value = line.value.trim();
    let encoding = line.param("ENCODING");
    let bytes = if encoding.iter().any(|e| e == "b" || e == "base64") {
        decode_base64(value)?
    } else if let Some(rest) = value
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("data:"))
        .and_then(|_| value.get(5..))
    {
        let (meta, data) = rest.split_once(',').ok_or(PhotoProblem::Unreadable)?;
        if !meta.to_ascii_lowercase().ends_with(";base64") {
            return Err(PhotoProblem::Unreadable);
        }
        decode_base64(data)?
    } else if value.contains("://") {
        return Err(PhotoProblem::Remote);
    } else {
        return Err(PhotoProblem::Unreadable);
    };
    if bytes.len() > MAX_PHOTO_BYTES {
        return Err(PhotoProblem::TooLarge);
    }
    let mime = sniff(&bytes).ok_or(PhotoProblem::NotPicture)?;
    match crate::html::image::pixels(&bytes) {
        Some(p) if p <= MAX_PHOTO_PIXELS => Ok(Photo { mime, bytes }),
        _ => Err(PhotoProblem::NotPicture),
    }
}

/// Counts a field not shown, and lists its property name (never its value:
/// upper case ASCII letters, digits and `-` only, each name once, at most
/// [`MAX_UNKNOWN_LISTED`]). A line that is not a content line (`None`) is
/// counted only.
fn not_shown(card: &mut Card, name: Option<&str>) {
    card.unknown_count = card.unknown_count.saturating_add(1);
    let Some(name) = name else {
        return;
    };
    if card.unknown.len() < MAX_UNKNOWN_LISTED && !card.unknown.iter().any(|n| n == name) {
        let text: String = name.chars().take(MAX_UNKNOWN_CHARS).collect();
        if !text.is_empty() {
            card.unknown.push(text);
        }
    }
}

/// Reads the card in `raw`; decodes its photo only when `with_photo`.
pub fn read_card(raw: &[u8], with_photo: bool) -> ReadCard {
    match read(raw, with_photo) {
        Ok(card) => ReadCard::Card(Box::new(card)),
        Err(why) => ReadCard::Unreadable(why),
    }
}

#[allow(clippy::too_many_lines)] // one pass over the properties
fn read(raw: &[u8], with_photo: bool) -> Result<Card, Unreadable> {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let folded = unfold(raw)?;
    let mut texts = Vec::with_capacity(folded.len());
    for line in folded {
        // U+0000 cannot be stored ([`crate::nul_text`]); it becomes U+FFFD here,
        // for every property (the texts are cleaned further below).
        let text = String::from_utf8(line).map_err(|_| Unreadable::Encoding)?;
        texts.push(crate::nul_text::clean(text));
    }
    let mut lines = texts
        .iter()
        .map(String::as_str)
        .filter(|l| !l.trim().is_empty());
    let first = lines.next().ok_or(Unreadable::NotVCard)?;
    if first.trim().eq_ignore_ascii_case("BEGIN:VLIST") {
        return read_vlist(lines);
    }
    if !first.trim().eq_ignore_ascii_case("BEGIN:VCARD") {
        return Err(Unreadable::NotVCard);
    }
    let mut parsed: Vec<Line<'_>> = Vec::new();
    let mut unparsed: Vec<&str> = Vec::new();
    for text in lines {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("END:VCARD") {
            break;
        }
        if trimmed.eq_ignore_ascii_case("BEGIN:VCARD") {
            return Err(Unreadable::Nested);
        }
        match parse_line(text) {
            Some(line) if line.name == "BEGIN" => return Err(Unreadable::Nested),
            Some(line) => parsed.push(line),
            None => unparsed.push(text),
        }
    }

    let version =
        parsed
            .iter()
            .find(|l| l.name == "VERSION")
            .map_or(CardVersion::Other, |l| match l.value.trim() {
                "2.1" => CardVersion::V21,
                "3.0" => CardVersion::V3,
                "4.0" => CardVersion::V4,
                _ => CardVersion::Other,
            });
    let group = parsed.iter().any(|l| {
        (l.name == "KIND" || l.name == "X-ADDRESSBOOKSERVER-KIND")
            && l.value.trim().eq_ignore_ascii_case("group")
    });
    // Apple's labels: `item1.X-ABLabel:Studio` labels `item1.TEL`. A map
    // (the first label of a group wins), at most `MAX_LABELS` groups, each
    // label cut short: a card with thousands of labels costs no more.
    let mut labels: HashMap<&str, String> = HashMap::new();
    for l in parsed.iter().filter(|l| l.name == "X-ABLABEL") {
        if labels.len() >= MAX_LABELS {
            break;
        }
        if let Some(group) = l.group.as_deref() {
            labels
                .entry(group)
                .or_insert_with(|| unescape(cut_chars(l.value, MAX_LABEL_SOURCE_CHARS)));
        }
    }
    let custom = |line: &Line<'_>| line.group.as_deref().and_then(|g| labels.get(g));

    let mut card = empty_card(
        version,
        if group {
            CardKind::Group
        } else {
            CardKind::Individual
        },
    );
    for _ in unparsed {
        not_shown(&mut card, None);
    }
    // A list's members, each once (a set: a card naming one member many
    // times costs no more).
    let mut members = Members::default();
    let mut emails: Vec<(u32, CardEmail)> = Vec::new();
    let mut phones: Vec<(u32, CardPhone)> = Vec::new();
    // The one-of fields already read (`FN`, `N`, …): another is not shown.
    let mut seen: Vec<&str> = Vec::new();
    for line in &parsed {
        let name = line.name.as_str();
        if name == "UID" {
            if card.uid_key.is_none() {
                card.uid_key = uid_key(line.value);
            }
            continue;
        }
        if group && matches!(name, "MEMBER" | "X-ADDRESSBOOKSERVER-MEMBER") {
            members.add(&mut card, member(line.value), line.value);
            continue;
        }
        if BOOKKEEPING.contains(&name) {
            continue;
        }
        if !SHOWN.contains(&name) {
            not_shown(&mut card, Some(name));
            continue;
        }
        if name == "PHOTO" {
            if card.has_photo {
                continue;
            }
            card.has_photo = true;
            if with_photo {
                match photo(line) {
                    Ok(p) => card.photo = Some(p),
                    Err(problem) => card.photo_problem = Some(problem),
                }
            }
            continue;
        }
        if line.undecodable() {
            not_shown(&mut card, Some(name));
            continue;
        }
        // A one-of field given again: the first is shown, this one counted.
        let once = matches!(
            name,
            "FN" | "N" | "NICKNAME" | "ORG" | "TITLE" | "NOTE" | "BDAY"
        );
        if once {
            if seen.contains(&name) {
                not_shown(&mut card, Some(name));
                continue;
            }
            seen.push(name);
        }
        let mut kept = true;
        match name {
            "FN" => {
                card.formatted_name = clean_line(&unescape(line.value), MAX_TEXT_CHARS);
            }
            "N" => {
                let parts = components(line.value, " ");
                card.name = NameParts {
                    family: component(&parts, 0),
                    given: component(&parts, 1),
                    additional: component(&parts, 2),
                    prefix: component(&parts, 3),
                    suffix: component(&parts, 4),
                };
            }
            "NICKNAME" => {
                let first = split_escaped(line.value, ',')
                    .into_iter()
                    .map(unescape)
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or_default();
                card.nickname = clean_line(&first, MAX_TEXT_CHARS);
            }
            "ORG" => {
                let parts = components(line.value, " ");
                card.company = parts
                    .iter()
                    .map(|p| clean_line(p, MAX_TEXT_CHARS))
                    .find(|p| !p.is_empty())
                    .unwrap_or_default();
            }
            "TITLE" => {
                card.title = clean_line(&unescape(line.value), MAX_TEXT_CHARS);
            }
            "EMAIL" => {
                let text = unescape(line.value);
                let text = text.trim();
                let text = text
                    .get(..7)
                    .filter(|p| p.eq_ignore_ascii_case("mailto:"))
                    .and_then(|_| text.get(7..))
                    .unwrap_or(text);
                let duplicate = emails
                    .iter()
                    .any(|(_, e)| e.address.eq_ignore_ascii_case(text));
                if duplicate {
                    // The same address twice: nothing lost.
                } else if emails.len() < MAX_ENTRIES && usable_address(text) {
                    emails.push((
                        line.preference(),
                        CardEmail {
                            label: label_of(line, custom(line), false),
                            address: text.to_owned(),
                        },
                    ));
                } else {
                    kept = false;
                }
            }
            "TEL" => {
                // The cap first: nothing is worked out for an entry not kept.
                if phones.len() >= MAX_ENTRIES {
                    kept = false;
                } else {
                    let value = unescape(line.value);
                    let value = value.trim();
                    let is_uri = line.param("VALUE").iter().any(|v| v == "uri")
                        || value
                            .get(..4)
                            .is_some_and(|p| p.eq_ignore_ascii_case("tel:"));
                    let number = if is_uri {
                        let rest = value
                            .get(..4)
                            .filter(|p| p.eq_ignore_ascii_case("tel:"))
                            .and_then(|_| value.get(4..))
                            .unwrap_or(value);
                        rest.split(';').next().unwrap_or("")
                    } else {
                        value
                    };
                    let text = clean_line(number, 100);
                    if text.is_empty() {
                        kept = false;
                    } else {
                        phones.push((
                            line.preference(),
                            CardPhone {
                                label: label_of(line, custom(line), true),
                                dial: dial_form(&text),
                                text,
                            },
                        ));
                    }
                }
            }
            "ADR" => {
                // The cap first: nothing is split or labelled for an entry
                // not kept (one past the cap is counted, even if empty).
                if card.addresses.len() >= MAX_ENTRIES {
                    kept = false;
                } else {
                    let parts = components(line.value, "\n");
                    let street_parts: Vec<String> = [0usize, 1, 2]
                        .iter()
                        .rev()
                        .filter_map(|i| parts.get(*i))
                        .map(|p| clean_multiline(p, MAX_TEXT_CHARS))
                        .filter(|p| !p.is_empty())
                        .collect();
                    let address = CardAddress {
                        label: label_of(line, custom(line), false),
                        street: street_parts.join("\n"),
                        locality: component(&parts, 3),
                        region: component(&parts, 4),
                        code: component(&parts, 5),
                        country: component(&parts, 6),
                    };
                    let empty = address.street.is_empty()
                        && address.locality.is_empty()
                        && address.region.is_empty()
                        && address.code.is_empty()
                        && address.country.is_empty();
                    // Empty: nothing to show and nothing lost.
                    if !empty {
                        card.addresses.push(address);
                    }
                }
            }
            "BDAY" => {
                card.birthday = birthday(line);
                kept = card.birthday.is_some();
            }
            "URL" => {
                if card.websites.len() >= MAX_ENTRIES {
                    kept = false;
                } else {
                    match website(&unescape(line.value)) {
                        Some(url) => {
                            if !card.websites.contains(&url) {
                                card.websites.push(url);
                            }
                        }
                        None => kept = false,
                    }
                }
            }
            "NOTE" => {
                card.note = clean_multiline(&unescape(line.value), MAX_NOTE_CHARS);
            }
            _ => kept = false,
        }
        if !kept {
            not_shown(&mut card, Some(name));
        }
    }
    // The preferred first; otherwise the card's order.
    emails.sort_by_key(|(pref, _)| *pref);
    phones.sort_by_key(|(pref, _)| *pref);
    card.emails = emails.into_iter().map(|(_, e)| e).collect();
    card.phones = phones.into_iter().map(|(_, p)| p).collect();
    Ok(card)
}

/// A card with nothing read yet.
fn empty_card(version: CardVersion, kind: CardKind) -> Card {
    Card {
        version,
        kind,
        problem: (version == CardVersion::V21).then_some(CardProblem::OldVersion),
        formatted_name: String::new(),
        name: NameParts::default(),
        nickname: String::new(),
        company: String::new(),
        title: String::new(),
        emails: Vec::new(),
        phones: Vec::new(),
        addresses: Vec::new(),
        birthday: None,
        websites: Vec::new(),
        note: String::new(),
        has_photo: false,
        photo: None,
        photo_problem: None,
        unknown_count: 0,
        unknown: Vec::new(),
        uid_key: None,
        members: Vec::new(),
        member_count: 0,
    }
}

/// Reads a SOGo list (`BEGIN:VLIST` … `END:VLIST`, `text/x-vlist`), the
/// lines after `BEGIN:VLIST` (unfolded, UTF-8, at most [`MAX_LINES`]
/// already): a list ([`CardKind::Group`]) named by `FN`, found by `UID`,
/// with a [`CardMember::Reference`] per `CARD` line (each once, at most
/// [`MAX_MEMBERS`], the rest counted). `NICKNAME` and `DESCRIPTION` are
/// shown as the nickname and the note; anything else is counted as not
/// shown. Same rules as a vCard: checked positions only, texts cleaned and
/// cut, and anything nested ([`Unreadable::Nested`]) unreadable.
fn read_vlist<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Card, Unreadable> {
    let mut card = empty_card(CardVersion::Other, CardKind::Group);
    let mut members = Members::default();
    let mut seen: Vec<&'static str> = Vec::new();
    for text in lines {
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("END:VLIST") {
            break;
        }
        let Some(line) = parse_line(text) else {
            not_shown(&mut card, None);
            continue;
        };
        let once = |seen: &mut Vec<&'static str>, name: &'static str| {
            if seen.contains(&name) {
                false
            } else {
                seen.push(name);
                true
            }
        };
        match line.name.as_str() {
            "CARD" => members.add(&mut card, reference(&line), line.value),
            "UID" => {
                if card.uid_key.is_none() {
                    card.uid_key = uid_key(line.value);
                }
            }
            "FN" if !line.undecodable() && once(&mut seen, "FN") => {
                card.formatted_name = clean_line(&unescape(line.value), MAX_TEXT_CHARS);
            }
            "NICKNAME" if !line.undecodable() && once(&mut seen, "NICKNAME") => {
                card.nickname = clean_line(&unescape(line.value), MAX_TEXT_CHARS);
            }
            "DESCRIPTION" if !line.undecodable() && once(&mut seen, "DESCRIPTION") => {
                card.note = clean_multiline(&unescape(line.value), MAX_NOTE_CHARS);
            }
            "BEGIN" => return Err(Unreadable::Nested),
            "VERSION" | "PRODID" | "REV" => {}
            other => not_shown(&mut card, Some(other)),
        }
    }
    Ok(card)
}
