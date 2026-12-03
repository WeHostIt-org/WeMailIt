//! Writing lists (Contacts, round four: `design/mockups/contact-lists-and-merge.html`,
//! decisions 1 to 7): a new list, a list renamed, members added and removed.
//!
//! - **The format** of a new list is decided in one place only,
//!   [`new_list_format`] (decision 1): SOGo's own list format
//!   (`BEGIN:VLIST`, `text/x-vlist`) in a SOGo address book, a vCard 4 group
//!   (`KIND:group` with `MEMBER`) anywhere else. A list that exists keeps its
//!   own format: a SOGo list, a vCard 4 group, or Apple's vCard 3 group
//!   (`X-ADDRESSBOOKSERVER-KIND:group` with `X-ADDRESSBOOKSERVER-MEMBER`).
//!   Writing SOGo's format over CardDAV has not been tried against a real
//!   SOGo yet.
//! - **A change is a difference** ([`ListChange`]): a new name, members to
//!   add and members to remove by their key ([`super::vcard::CardMember::key`]).
//!   Only the lines it names are written; every other line (members that
//!   cannot be edited here, a list inside a list, members past 1,000, fields
//!   WeMailIt cannot show, the order) is copied byte for byte, as
//!   [`super::edit`] does for people.
//! - **Members** are contacts of the list's own address book or plain
//!   addresses (decision 2): a contact is named by its `UID`
//!   (`urn:uuid:…`) in a vCard list and by its file name (with its address
//!   and name beside it) in a SOGo list.
//! - **Limits** (decision 5): at most [`MAX_LIST_MEMBERS`] members a list and
//!   [`MAX_ADD_MEMBERS`] added at once; a list with more members can be
//!   renamed, not changed member by member.
//! - **No line injection.** Values are escaped, parameter values quoted,
//!   control and direction-changing characters refused by the checks, and
//!   every line written is folded at 75 octets.
//!
//! Nothing here panics on any input: slicing is by checked positions only.

use std::collections::HashSet;

use super::edit::{
    escape, fold, head_end, problem, refused_char, Applied, FieldProblem, NotEditable, PRODID,
};
use super::vcard::{
    file_key, is_vlist, member_line_address, member_line_email, member_line_key, parse_line,
    read_card, uid_key, usable_address, CardKind, CardVersion, ReadCard, MAX_MEMBERS,
};
use crate::model::DavItemId;

/// Most members of a list changed member by member (the most WeMailIt reads).
pub const MAX_LIST_MEMBERS: usize = MAX_MEMBERS;
/// Most members added in one change.
pub const MAX_ADD_MEMBERS: usize = 500;
/// Most members removed in one change.
pub const MAX_REMOVE_MEMBERS: usize = MAX_MEMBERS;
/// Most characters of a list's name.
pub const MAX_LIST_NAME_CHARS: usize = 255;
/// Most content lines of a list WeMailIt changes.
pub const MAX_LIST_LINES: usize = 5_000;
/// How long a change of a list can be undone (seconds): the note offers
/// Undo for 10 seconds; the rest is room for a slow answer.
pub const LIST_UNDO_SECS: i64 = 120;
/// Most changes kept for Undo per account (the oldest dropped).
pub const MAX_LIST_UNDO_PER_ACCOUNT: i64 = 50;
/// The content type of a SOGo list written.
pub const VLIST_CONTENT_TYPE: &str = "text/x-vlist; charset=utf-8";

/// The format of a new list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFormat {
    /// SOGo's own list (`BEGIN:VLIST`, `text/x-vlist`, a `.vlf` file).
    Sogo,
    /// A vCard 4 group (`KIND:group`, `MEMBER`, a `.vcf` file).
    VCard4,
}

impl ListFormat {
    /// The file name ending of a new list.
    pub fn extension(self) -> &'static str {
        match self {
            ListFormat::Sogo => "vlf",
            ListFormat::VCard4 => "vcf",
        }
    }
}

/// Decision 1, the one place it is made: the format of a new list in the
/// address book at `book_href`. A SOGo address book (its path has SOGo's
/// `/SOGo/dav/`, as Mailcow's do) gets SOGo's own list format, so SOGo's web
/// page shows the list (what phone apps show is not known); any other gets a
/// vCard 4 group.
///
/// Unsure: SOGo has not yet been seen to take a list written over CardDAV
/// in its own format. A server that refuses it (`403`, `415`, `422`) gets a
/// vCard 4 group in the same book instead (the engine's `put_new_list`).
pub fn new_list_format(book_href: &str) -> ListFormat {
    if book_href.contains("/SOGo/dav/") {
        ListFormat::Sogo
    } else {
        ListFormat::VCard4
    }
}

/// The content type a card is written with: SOGo's list type for a SOGo
/// list, else a vCard.
pub fn content_type(raw: &[u8]) -> &'static str {
    if is_vlist(raw) {
        VLIST_CONTENT_TYPE
    } else {
        "text/vcard; charset=utf-8"
    }
}

/// A member to add, as asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewMember {
    /// A person of the list's own address book.
    Contact(DavItemId),
    /// A plain address (no contact is made), with an optional name.
    Address {
        /// The address.
        address: String,
        /// The name (empty: none). Only a SOGo list keeps it.
        name: String,
    },
}

/// A member as written, found by the engine from the stored contact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberLine {
    /// A contact of the list's own address book.
    Card {
        /// Its `UID` as written in its card (`None`: it has none).
        uid: Option<String>,
        /// Its file name (the last part of its address, decoded).
        file: Option<String>,
        /// Its first email address.
        email: Option<String>,
        /// Its name.
        name: String,
    },
    /// A plain address.
    Address {
        /// The address.
        address: String,
        /// The name (empty: none).
        name: String,
    },
}

/// How member lines are written in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// SOGo's `CARD;EMAIL=…;FN=…:<file name>`.
    Sogo,
    /// vCard 4's `MEMBER:`.
    Member,
    /// Apple's vCard 3 `X-ADDRESSBOOKSERVER-MEMBER:`.
    Apple,
}

impl MemberLine {
    /// Its key in a list of `style` (the key the reader gives the line
    /// written), `None` when it cannot be written there.
    fn key(&self, style: Style) -> Option<String> {
        match (self, style) {
            (MemberLine::Card { file, .. }, Style::Sogo) => {
                file.as_deref().and_then(file_key).map(|k| format!("f:{k}"))
            }
            (MemberLine::Card { uid, .. }, _) => {
                uid.as_deref().and_then(uid_key).map(|k| format!("c:{k}"))
            }
            (MemberLine::Address { address, .. }, Style::Sogo) => {
                Some(format!("r:{}", super::address_key(address)))
            }
            (MemberLine::Address { address, .. }, _) => {
                Some(format!("a:{}", super::address_key(address)))
            }
        }
    }

    /// The line (unfolded) for a list of `style`.
    fn line(&self, style: Style) -> Option<String> {
        let prop = match style {
            Style::Sogo => "CARD",
            Style::Member => "MEMBER",
            Style::Apple => "X-ADDRESSBOOKSERVER-MEMBER",
        };
        match (self, style) {
            (
                MemberLine::Card {
                    file: Some(file),
                    email,
                    name,
                    ..
                },
                Style::Sogo,
            ) => Some(format!(
                "CARD{}{}:{}",
                email
                    .as_deref()
                    .map_or_else(String::new, |e| format!(";EMAIL={}", quoted(e))),
                if name.is_empty() {
                    String::new()
                } else {
                    format!(";FN={}", quoted(name))
                },
                escape(file)
            )),
            // A SOGo member needs its file; a vCard member its UID.
            (MemberLine::Card { .. }, Style::Sogo) | (MemberLine::Card { uid: None, .. }, _) => {
                None
            }
            (MemberLine::Card { uid: Some(uid), .. }, _) => {
                let uid = uid.trim();
                // A UID that is a URI already (`urn:uuid:…`) is written as
                // it is; any other is made one, as Apple does.
                Some(if uid.contains(':') {
                    format!("{prop}:{uid}")
                } else {
                    format!("{prop}:urn:uuid:{uid}")
                })
            }
            (MemberLine::Address { address, name }, Style::Sogo) => Some(format!(
                "CARD;EMAIL={}{}:",
                quoted(address),
                if name.is_empty() {
                    String::new()
                } else {
                    format!(";FN={}", quoted(name))
                }
            )),
            (MemberLine::Address { address, .. }, _) => {
                Some(format!("{prop}:mailto:{}", percent_encode(address)))
            }
        }
    }
}

/// A parameter value, always quoted; a double quote (which cannot stand in
/// one) becomes a single one, and control characters spaces.
fn quoted(value: &str) -> String {
    let inner: String = value
        .chars()
        .map(|c| match c {
            '"' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    format!("\"{inner}\"")
}

/// An address as the part of a `mailto:` address: anything but letters,
/// digits and `@ . _ + -` percent-encoded.
fn percent_encode(address: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(address.len());
    for b in address.trim().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// A change to a list: each part optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListChange {
    /// The new name (checked).
    pub name: Option<String>,
    /// Members to add (each once; one already in the list is skipped).
    pub add: Vec<MemberLine>,
    /// Members to remove, by key (a key not in the list is ignored).
    pub remove: Vec<String>,
}

/// Why a change cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRefused {
    /// The card is not one WeMailIt changes.
    NotEditable(NotEditable),
    /// Something to fix (nothing is asked of the server).
    Invalid(Vec<FieldProblem>),
}

/// Checks a list's name (`name`).
pub fn check_name(name: &str) -> Vec<FieldProblem> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return vec![problem("name", "required", "Give the list a name.")];
    }
    if trimmed.chars().any(|c| refused_char(c, false)) {
        return vec![problem(
            "name",
            "control_characters",
            "Remove the control characters (such as tabs or line breaks) from the name.",
        )];
    }
    if trimmed.chars().count() > MAX_LIST_NAME_CHARS {
        return vec![problem(
            "name",
            "too_long",
            format!("A list's name can be up to {MAX_LIST_NAME_CHARS} characters."),
        )];
    }
    Vec::new()
}

/// Checks a plain address to add (`field` names it, such as `add.2`).
pub fn check_address_member(field: &str, address: &str, name: &str) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    if !usable_address(address.trim()) {
        out.push(problem(
            format!("{field}.address"),
            "email",
            "Enter a whole email address, such as name@example.com.",
        ));
    }
    if name.chars().any(|c| refused_char(c, false)) {
        out.push(problem(
            format!("{field}.name"),
            "control_characters",
            "Remove the control characters (such as tabs or line breaks) from the name.",
        ));
    } else if name.chars().count() > MAX_LIST_NAME_CHARS {
        out.push(problem(
            format!("{field}.name"),
            "too_long",
            "This is longer than WeMailIt saves.",
        ));
    }
    out
}

/// The problem of a list that has more members than WeMailIt changes one by
/// one.
fn too_many_members() -> FieldProblem {
    problem(
        "members",
        "too_many",
        format!(
            "This list has more than {MAX_LIST_MEMBERS} members: WeMailIt can rename it, but not \
             change its members."
        ),
    )
}

/// One logical line of a card: its bytes (folds and line end included) and
/// its text unfolded.
#[derive(Debug, Clone)]
struct Logical {
    start: usize,
    end: usize,
    text: String,
}

/// A list's lines between its `BEGIN` and `END`.
#[derive(Debug)]
struct ListDoc<'a> {
    raw: &'a [u8],
    lines: Vec<Logical>,
    begin: usize,
    end: usize,
    eol: &'static str,
    vlist: bool,
}

impl<'a> ListDoc<'a> {
    fn parse(raw: &'a [u8]) -> Option<Self> {
        let mut lines: Vec<Logical> = Vec::new();
        let mut texts: Vec<Vec<u8>> = Vec::new();
        let mut at = 0usize;
        while at < raw.len() {
            let rest = raw.get(at..)?;
            let len = rest
                .iter()
                .position(|b| *b == b'\n')
                .map_or(rest.len(), |i| i + 1);
            let physical = rest.get(..len)?;
            let content = physical.strip_suffix(b"\n").unwrap_or(physical);
            let content = content.strip_suffix(b"\r").unwrap_or(content);
            match content.first() {
                Some(b' ' | b'\t') if !lines.is_empty() => {
                    if let (Some(last), Some(text)) = (lines.last_mut(), texts.last_mut()) {
                        last.end = at + len;
                        text.extend_from_slice(content.get(1..).unwrap_or_default());
                    }
                }
                _ => {
                    lines.push(Logical {
                        start: at,
                        end: at + len,
                        text: String::new(),
                    });
                    texts.push(content.to_vec());
                }
            }
            at += len;
        }
        for (line, text) in lines.iter_mut().zip(texts) {
            line.text = String::from_utf8(text).ok()?;
        }
        let vlist = is_vlist(raw);
        let (open, close) = if vlist {
            ("BEGIN:VLIST", "END:VLIST")
        } else {
            ("BEGIN:VCARD", "END:VCARD")
        };
        let is = |l: &Logical, what: &str| {
            l.text
                .trim_start_matches('\u{FEFF}')
                .trim()
                .eq_ignore_ascii_case(what)
        };
        let begin = lines.iter().position(|l| !l.text.trim().is_empty())?;
        if !is(lines.get(begin)?, open) {
            return None;
        }
        let end = begin + 1 + lines.get(begin + 1..)?.iter().position(|l| is(l, close))?;
        let eol = if raw.windows(2).any(|w| w == b"\r\n") || !raw.contains(&b'\n') {
            "\r\n"
        } else {
            "\n"
        };
        Some(Self {
            raw,
            lines,
            begin,
            end,
            eol,
            vlist,
        })
    }

    /// Indexes of the content lines.
    fn content(&self) -> std::ops::Range<usize> {
        self.begin + 1..self.end
    }

    fn name_of(&self, i: usize) -> Option<String> {
        self.lines
            .get(i)
            .and_then(|l| parse_line(&l.text))
            .map(|p| p.name)
    }
}

/// Whether the list card in `raw` can be changed by WeMailIt (its book and
/// version are the caller's to check).
///
/// # Errors
///
/// Why not.
pub fn list_editable(raw: &[u8]) -> Result<(), NotEditable> {
    let card = match read_card(raw, false) {
        ReadCard::Card(card) => card,
        ReadCard::Unreadable(_) => return Err(NotEditable::Unreadable),
    };
    if card.kind != CardKind::Group {
        return Err(NotEditable::Unreadable);
    }
    let doc = ListDoc::parse(raw).ok_or(NotEditable::Unreadable)?;
    if !doc.vlist && !matches!(card.version, CardVersion::V3 | CardVersion::V4) {
        return Err(NotEditable::OldVersion);
    }
    if doc.end.saturating_sub(doc.begin + 1) > MAX_LIST_LINES {
        return Err(NotEditable::TooLarge);
    }
    Ok(())
}

/// The `UID` of the card in `raw` exactly as written in its line (still
/// escaped, trimmed), if it is one a list can name. A member line names it
/// with that very text, so the list reads it back with the key the card
/// has ([`uid_key`] unescapes once on both sides).
pub fn card_uid(raw: &[u8]) -> Option<String> {
    let doc = ListDoc::parse(raw)?;
    doc.content().find_map(|i| {
        let line = parse_line(&doc.lines.get(i)?.text)?;
        if line.name != "UID" {
            return None;
        }
        let value = line.value.trim().to_owned();
        uid_key(&value).map(|_| value)
    })
}

/// Each member line of the list `raw`: its key, and the email address it
/// names as written (a SOGo `CARD` line's `EMAIL`, a `mailto:` member);
/// `None` for a line naming a card only (by `UID`). Empty for a card that is
/// not a list WeMailIt reads.
pub fn member_addresses(raw: &[u8]) -> Vec<(String, Option<String>)> {
    let Some(doc) = ListDoc::parse(raw) else {
        return Vec::new();
    };
    doc.content()
        .filter_map(|i| {
            let line = parse_line(&doc.lines.get(i)?.text)?;
            let key = member_line_key(&line, doc.vlist)?;
            Some((key, member_line_email(&line, doc.vlist)))
        })
        .collect()
}

/// Whether the list `raw` names members by vCard `UID` (vCard 4 `MEMBER`,
/// Apple's `X-ADDRESSBOOKSERVER-MEMBER`) rather than SOGo's `CARD` lines,
/// which carry the address used.
pub fn names_by_uid(raw: &[u8]) -> bool {
    !is_vlist(raw)
}

/// The file name of the item at `href` (its last part, percent-decoded), if
/// a SOGo list can name it.
pub fn file_name(href: &str) -> Option<String> {
    let last = href.trim().trim_end_matches('/').rsplit('/').next()?;
    let decoded = super::percent_decode(last).unwrap_or_else(|| last.to_owned());
    // A name that would not read back as itself (a `/` the reader takes for
    // a path, a `%` it would decode again) cannot name a member.
    if decoded.contains(['/', '%']) {
        return None;
    }
    file_key(&decoded)?;
    if decoded.chars().any(|c| refused_char(c, false)) {
        return None;
    }
    Some(decoded)
}

/// Applies `change` to the list card `raw` at `now` (Unix seconds), line by
/// line.
///
/// # Errors
///
/// [`ListRefused::NotEditable`] for a card WeMailIt does not change,
/// [`ListRefused::Invalid`] for a change past the limits.
#[allow(clippy::too_many_lines)] // one pass over the lines
pub fn apply_change(raw: &[u8], change: &ListChange, now: i64) -> Result<Applied, ListRefused> {
    list_editable(raw).map_err(ListRefused::NotEditable)?;
    let card = match read_card(raw, false) {
        ReadCard::Card(card) => card,
        ReadCard::Unreadable(_) => return Err(ListRefused::NotEditable(NotEditable::Unreadable)),
    };
    let doc = ListDoc::parse(raw).ok_or(ListRefused::NotEditable(NotEditable::Unreadable))?;
    let names: Vec<(usize, String)> = doc
        .content()
        .filter_map(|i| doc.name_of(i).map(|n| (i, n)))
        .collect();
    let style = if doc.vlist {
        Style::Sogo
    } else if names.iter().any(|(_, n)| n == "X-ADDRESSBOOKSERVER-KIND") {
        Style::Apple
    } else {
        Style::Member
    };

    // The members there now: each line's key, and the addresses named.
    let mut members: Vec<(usize, String)> = Vec::new();
    let mut addresses: Vec<(usize, String)> = Vec::new();
    for i in doc.content() {
        let Some(line) = doc.lines.get(i).and_then(|l| parse_line(&l.text)) else {
            continue;
        };
        if let Some(key) = member_line_key(&line, doc.vlist) {
            members.push((i, key));
        }
        if let Some(address) = member_line_address(&line, doc.vlist) {
            addresses.push((i, address));
        }
    }
    let existing: HashSet<&str> = members.iter().map(|(_, k)| k.as_str()).collect();

    // What to add: each once, not those there already; adding back one
    // being removed keeps it where it is.
    let mut removing: HashSet<&str> = change.remove.iter().map(String::as_str).collect();
    // The addresses that stay named (a contact whose address is a plain
    // member already, or an address that a member line names, is in the
    // list: never written twice).
    let mut in_list_addresses: HashSet<String> = addresses
        .iter()
        .filter(|(i, _)| {
            members
                .iter()
                .find(|(j, _)| j == i)
                .is_none_or(|(_, k)| !removing.contains(k.as_str()))
        })
        .map(|(_, a)| a.clone())
        .collect();
    let mut added: Vec<String> = Vec::new();
    let mut added_keys: HashSet<String> = HashSet::new();
    for m in &change.add {
        let Some(mut key) = m.key(style) else {
            return Err(ListRefused::Invalid(vec![problem(
                "add",
                "not_member",
                "This contact cannot be put in this list: its card has no name the list can use.",
            )]));
        };
        if removing.remove(key.as_str()) {
            continue;
        }
        let mut m = m.clone();
        if existing.contains(key.as_str()) || added_keys.contains(&key) {
            // A SOGo list naming this card already, at another address
            // (a merge pointing a second line to the kept contact): that
            // address is kept as a plain member line, never dropped
            // (recheck L-d). One it names already is not written twice. A
            // change that removes nothing (Add To List) skips it as before.
            if change.remove.is_empty() {
                continue;
            }
            let (
                MemberLine::Card {
                    email: Some(email),
                    name,
                    ..
                },
                Style::Sogo,
            ) = (&m, style)
            else {
                continue;
            };
            m = MemberLine::Address {
                address: email.clone(),
                name: name.clone(),
            };
            match m.key(style) {
                Some(k) if !existing.contains(k.as_str()) && !added_keys.contains(&k) => key = k,
                _ => continue,
            }
        }
        let address = match &m {
            MemberLine::Card { email, .. } => email.as_deref(),
            MemberLine::Address { address, .. } => Some(address.as_str()),
        }
        .map(|a| a.trim().to_lowercase());
        if let Some(address) = address {
            if !in_list_addresses.insert(address) {
                continue;
            }
        }
        let Some(line) = m.line(style) else {
            return Err(ListRefused::Invalid(vec![problem(
                "add",
                "not_member",
                "This contact cannot be put in this list: its card has no name the list can use.",
            )]));
        };
        added_keys.insert(key);
        added.push(line);
    }
    let removed: HashSet<usize> = members
        .iter()
        .filter(|(_, k)| removing.contains(k.as_str()))
        .map(|(i, _)| *i)
        .collect();

    // Limits: a list past 1,000 members is renamed only; never past 1,000.
    let count = u32::try_from(existing.len())
        .unwrap_or(u32::MAX)
        .max(card.member_count);
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if (!added.is_empty() || !removed.is_empty()) && count > MAX_LIST_MEMBERS {
        return Err(ListRefused::Invalid(vec![too_many_members()]));
    }
    let removed_keys = members
        .iter()
        .filter(|(i, _)| removed.contains(i))
        .map(|(_, k)| k.as_str())
        .collect::<HashSet<_>>()
        .len();
    if !added.is_empty() && count.saturating_sub(removed_keys) + added.len() > MAX_LIST_MEMBERS {
        return Err(ListRefused::Invalid(vec![problem(
            "add",
            "too_many",
            format!("A list can hold up to {MAX_LIST_MEMBERS} members."),
        )]));
    }

    // The name: the first `FN` (and the first part of `N`, when there is
    // one) of a vCard; `FN` of a SOGo list.
    let mut replace: Vec<(usize, String)> = Vec::new();
    let mut insert_name: Option<String> = None;
    if let Some(name) = change.name.as_deref().map(str::trim) {
        if name != card.formatted_name {
            let first = |wanted: &str| names.iter().find(|(_, n)| n == wanted).map(|(i, _)| *i);
            match first("FN") {
                Some(i) => {
                    let text = doc.lines.get(i).map_or("", |l| l.text.as_str());
                    if parse_line(text).is_none_or(|l| l.undecodable()) {
                        return Err(ListRefused::NotEditable(NotEditable::Undecodable));
                    }
                    replace.push((i, with_value(text, &escape(name))));
                }
                None => insert_name = Some(format!("FN:{}", escape(name))),
            }
            if !doc.vlist {
                if let Some(i) = first("N") {
                    let text = doc.lines.get(i).map_or("", |l| l.text.as_str());
                    if let Some(line) = parse_line(text).filter(|l| !l.undecodable()) {
                        let rest = first_part_rest(line.value);
                        replace.push((i, with_value(text, &format!("{}{rest}", escape(name)))));
                    }
                }
            }
        }
    }

    if added.is_empty() && removed.is_empty() && replace.is_empty() && insert_name.is_none() {
        return Ok(Applied::Unchanged);
    }

    // `REV` of a vCard (a SOGo list has none of its own).
    let mut add_rev: Option<String> = None;
    if !doc.vlist {
        let stamp = crate::dav::xml::ical_utc(now);
        match names.iter().find(|(_, n)| n == "REV") {
            Some((i, _)) => {
                let text = doc.lines.get(*i).map_or("", |l| l.text.as_str());
                replace.push((*i, with_value(text, &stamp)));
            }
            None => add_rev = Some(format!("REV:{stamp}")),
        }
    }

    // New members go after the last member line, else before `END`.
    let after = members.last().map(|(i, _)| *i);
    let mut out: Vec<u8> = Vec::with_capacity(raw.len() + added.len() * 80 + 128);
    let push_written = |out: &mut Vec<u8>, text: &str| {
        if out.last().is_some_and(|b| *b != b'\n') {
            out.extend_from_slice(doc.eol.as_bytes());
        }
        out.extend_from_slice(fold(text, doc.eol).as_bytes());
    };
    for (i, line) in doc.lines.iter().enumerate() {
        if i == doc.end {
            if after.is_none() {
                for text in &added {
                    push_written(&mut out, text);
                }
            }
            if let Some(text) = &insert_name {
                push_written(&mut out, text);
            }
            if let Some(text) = &add_rev {
                push_written(&mut out, text);
            }
        }
        // A removed line is left out (new members still go after it).
        if let Some((_, text)) = replace.iter().find(|(at, _)| *at == i) {
            push_written(&mut out, text);
        } else if !removed.contains(&i) {
            if out.last().is_some_and(|b| *b != b'\n') {
                out.extend_from_slice(doc.eol.as_bytes());
            }
            out.extend_from_slice(doc.raw.get(line.start..line.end).unwrap_or_default());
        }
        if Some(i) == after {
            for text in &added {
                push_written(&mut out, text);
            }
        }
    }
    Ok(Applied::Changed(out))
}

/// `text` with its value replaced by `value` (escaped already), its name and
/// parameters as written.
fn with_value(text: &str, value: &str) -> String {
    match head_end(text) {
        Some(colon) => format!("{}:{value}", text.get(..colon).unwrap_or("")),
        None => text.to_owned(),
    }
}

/// What follows the first part of a structured value (from its first `;`
/// that is not escaped), as written.
fn first_part_rest(value: &str) -> &str {
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ';' {
            return value.get(i..).unwrap_or("");
        }
    }
    ""
}

/// A new list in `format` named `name` (checked) with `uid` and `members`,
/// made at `now`.
///
/// # Errors
///
/// [`ListRefused::Invalid`] for members past the limits or one that cannot
/// be written in `format`.
pub fn new_list(
    format: ListFormat,
    uid: &str,
    name: &str,
    members: &[MemberLine],
    now: i64,
) -> Result<Vec<u8>, ListRefused> {
    let name = escape(name.trim());
    let template = match format {
        ListFormat::Sogo => format!(
            "BEGIN:VLIST\r\nUID:{}\r\nVERSION:1.0\r\nPRODID:{PRODID}\r\nFN:{name}\r\nEND:VLIST\r\n",
            escape(uid)
        ),
        ListFormat::VCard4 => format!(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nPRODID:{PRODID}\r\nUID:urn:uuid:{}\r\nKIND:group\r\n\
             FN:{name}\r\nREV:{}\r\nEND:VCARD\r\n",
            escape(uid),
            crate::dav::xml::ical_utc(now)
        ),
    };
    // The template's own lines are folded already (a long name is one line
    // only after the first change); write it through a change so every
    // line is folded.
    let template = refold(&template);
    if members.is_empty() {
        return Ok(template.into_bytes());
    }
    let change = ListChange {
        name: None,
        add: members.to_vec(),
        remove: Vec::new(),
    };
    match apply_change(template.as_bytes(), &change, now)? {
        Applied::Changed(bytes) => Ok(bytes),
        Applied::Unchanged => Ok(template.into_bytes()),
    }
}

/// Every line of `text` (`\r\n` ends) folded at 75 octets.
fn refold(text: &str) -> String {
    text.split_terminator("\r\n")
        .map(|l| fold(l, "\r\n"))
        .collect()
}

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
