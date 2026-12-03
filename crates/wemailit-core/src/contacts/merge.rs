//! Finding duplicate contacts and merging them (Contacts round five,
//! `design/mockups/contact-lists-and-merge.html` decisions 8 to 17).
//!
//! - **Finding** (decisions 8, 9): over the stored cards of one account,
//!   never asking a server. Two people are grouped by the same email address
//!   (ASCII case ignored, [`super::address_key`]) or the same phone number
//!   ([`phone_match`]: the full digits; the same number written with and
//!   without its country code or trunk `0` is the same) — both "Likely" —
//!   or numbers only alike (the same last nine digits) or the same full name
//!   ([`super::name_key`]: case, accents and spaces ignored), "Possible".
//!   A value shared by more than
//!   [`MAX_SHARED_VALUE`] people (a switchboard number) groups nobody. Lists
//!   are never grouped.
//! - **Not The Same Person** (decision 11): pairs remembered by WeMailIt per
//!   account (`contact_not_same`), never written to a card.
//! - **Merging** (decisions 12 to 14): the kept card is changed line by line
//!   ([`super::edit::apply`]): emails, phones and postal addresses of all are
//!   joined (each once), websites too; name, nickname, company and title,
//!   birthday, note (or both notes) and photo come from the contact chosen
//!   for each. Fields WeMailIt cannot show stay on the kept card as they are,
//!   and the other cards' ones the kept card lacks are added as written
//!   ([`merged_card`]).
//!
//! The writing order and Undo (decisions 15 to 17) are the engine's
//! (`engine/contacts_merge.rs`).

use std::collections::{HashMap, HashSet};

use super::edit::{
    self, escape, Applied, CardLine, ContactFields, FieldProblem, NotEditable, MAX_CARD_BYTES,
};
use super::vcard::{parse_line, read_card, Card, CardVersion, ReadCard, BOOKKEEPING, SHOWN};
use super::{address_key, name_key};
use crate::model::DavItemId;

/// Fewest contacts of one merge.
pub const MIN_MERGE: usize = 2;
/// Most contacts of one merge.
pub const MAX_MERGE: usize = 5;
/// Most people of one account compared when looking for duplicates (the
/// first by id; past it the answer says so).
pub const MAX_DUPLICATE_CONTACTS: usize = 5_000;
/// Most groups answered.
pub const MAX_GROUPS: usize = 500;
/// Most contacts of one group answered (the rest are counted).
pub const MAX_GROUP_CONTACTS: usize = 20;
/// A value (address, number, name) shared by more people than this groups
/// nobody: it is a shared one (a company's switchboard), not a duplicate.
pub const MAX_SHARED_VALUE: usize = 50;
/// Most "Not The Same Person" pairs kept per account (the oldest dropped).
pub const MAX_HIDDEN_PAIRS: i64 = 5_000;
/// Most contacts named at once to hide or show again.
pub const MAX_HIDE_CONTACTS: usize = MAX_GROUP_CONTACTS;
/// Fewest digits of a phone number that is compared.
const MIN_PHONE_DIGITS: usize = 6;
/// How many of the last digits of a phone number are compared to find the
/// numbers worth comparing in full ([`phone_key`]).
const PHONE_KEY_DIGITS: usize = 9;
/// Most digits of a country calling code.
const MAX_COUNTRY_DIGITS: usize = 3;

/// The bucket two phone numbers are compared in: the ASCII digits, leading
/// zeros dropped, the last nine; `None` under six digits. Only a first
/// sieve: numbers of one bucket are then compared in full
/// ([`phone_match`]).
pub fn phone_key(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_start_matches('0');
    if digits.len() < MIN_PHONE_DIGITS {
        return None;
    }
    let start = digits.len().saturating_sub(PHONE_KEY_DIGITS);
    digits.get(start..).map(str::to_owned)
}

/// A phone number reduced to what is compared: its digits, and whether it
/// is written with a country code (`+44 …` or `0044 …`; the `00` dropped).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PhoneNumber {
    digits: String,
    international: bool,
}

fn phone_number(text: &str) -> Option<PhoneNumber> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let plus = text.trim_start().starts_with('+');
    let (digits, international) = match digits.strip_prefix("00") {
        Some(rest) if !plus => (rest.to_owned(), true),
        _ => (digits, plus),
    };
    (digits.trim_start_matches('0').len() >= MIN_PHONE_DIGITS).then_some(PhoneNumber {
        digits,
        international,
    })
}

/// How alike two phone numbers are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PhoneMatch {
    /// The same digits, written the same way (with or without a country
    /// code).
    Same,
    /// The same number written with and without its country code or trunk
    /// `0`: the rest of the digits are identical, and they differ by
    /// exactly a country code (1 to 3 digits) or a leading `0`.
    Equal,
    /// Only alike (the same last nine digits): maybe the same person, never
    /// joined as one number.
    Alike,
    /// Different numbers.
    Different,
}

/// Compares two phone numbers as written (decision 8, review M2).
pub(crate) fn phone_match(a: &str, b: &str) -> PhoneMatch {
    let (Some(x), Some(y)) = (phone_number(a), phone_number(b)) else {
        return if a.trim() == b.trim() {
            PhoneMatch::Same
        } else {
            PhoneMatch::Different
        };
    };
    if x.digits == y.digits && x.international == y.international {
        return PhoneMatch::Same;
    }
    let equal = match (x.international, y.international) {
        (true, false) => with_country(&x.digits, &y.digits),
        (false, true) => with_country(&y.digits, &x.digits),
        (false, false) => trunk_zero(&x.digits, &y.digits) || trunk_zero(&y.digits, &x.digits),
        (true, true) => false,
    };
    if equal {
        PhoneMatch::Equal
    } else if phone_key(a).is_some() && phone_key(a) == phone_key(b) {
        PhoneMatch::Alike
    } else {
        PhoneMatch::Different
    }
}

/// `international` is `national` (its one trunk `0` dropped, if any) after
/// a country code of 1 to 3 digits that does not start with `0`.
fn with_country(international: &str, national: &str) -> bool {
    let rest = national.strip_prefix('0').unwrap_or(national);
    if rest.len() < MIN_PHONE_DIGITS || rest.starts_with('0') {
        return false;
    }
    international.strip_suffix(rest).is_some_and(|code| {
        (1..=MAX_COUNTRY_DIGITS).contains(&code.len()) && !code.starts_with('0')
    })
}

/// `long` is `short` with one trunk `0` before it.
fn trunk_zero(long: &str, short: &str) -> bool {
    long.strip_prefix('0') == Some(short) && !short.starts_with('0')
}

/// Why contacts are grouped, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchReason {
    /// The same email address ("Likely").
    Email,
    /// The same phone number ("Likely"): the same digits, or with and
    /// without the country code or trunk `0` ([`PhoneMatch::Equal`]).
    Phone,
    /// Phone numbers that are only alike: the same last nine digits
    /// ("Possible", [`PhoneMatch::Alike`]).
    PhoneAlike,
    /// The same full name only ("Possible").
    Name,
}

impl MatchReason {
    /// The wire name (an alike number is a phone match, answered as
    /// "Possible").
    pub fn as_str(self) -> &'static str {
        match self {
            MatchReason::Email => "email",
            MatchReason::Phone | MatchReason::PhoneAlike => "phone",
            MatchReason::Name => "name",
        }
    }

    /// "Likely" (email, the same phone number) rather than "Possible"
    /// (alike numbers, name).
    pub fn likely(self) -> bool {
        matches!(self, MatchReason::Email | MatchReason::Phone)
    }
}

/// A person compared when looking for duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub id: DavItemId,
    /// The stored item's key (its path): "Not The Same Person" pairs name it.
    pub key: String,
    /// The person's name (`FN`, else given and family name), as shown.
    pub name: String,
    pub name_key: Option<String>,
    /// Each address once: its key and as written.
    pub emails: Vec<(String, String)>,
    /// Each number once: its key and as written.
    pub phones: Vec<(String, String)>,
}

/// The person name of a card: `FN`, else given and family name (never the
/// company or an address, which [`super::display_name`] falls back to).
fn person_name(card: &Card) -> String {
    if !card.formatted_name.trim().is_empty() {
        return card.formatted_name.trim().to_owned();
    }
    [card.name.given.trim(), card.name.family.trim()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Most phone numbers of a card Find Duplicates compares.
pub(crate) const MAX_DUP_PHONES: usize = 20;
/// Longest phone number (bytes, as written) Find Duplicates compares.
const MAX_DUP_PHONE_BYTES: usize = 100;
/// Longest person name (bytes) Find Duplicates keeps.
const MAX_DUP_NAME_BYTES: usize = 1_000;

/// What Find Duplicates compares of a person beside its addresses, kept
/// with its index row (`contact_index.dup_*`, review M6), so finding
/// duplicates never reads whole cards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DupIndex {
    /// The person name (`FN`, else given and family name).
    pub name: String,
    /// Its phone numbers as written, one per line (at most
    /// [`MAX_DUP_PHONES`]).
    pub phones: String,
    /// The date of its last change (`REV`, `YYYY-MM-DD`), if the card says.
    pub changed: Option<String>,
}

/// The [`DupIndex`] of a person's `card` (stored text `raw`).
pub(crate) fn dup_index(card: &Card, raw: &[u8]) -> DupIndex {
    let mut phones: Vec<&str> = Vec::new();
    for p in &card.phones {
        let text = p.text.trim();
        if text.is_empty() || text.len() > MAX_DUP_PHONE_BYTES || text.contains(['\r', '\n']) {
            continue;
        }
        if phones.len() >= MAX_DUP_PHONES {
            break;
        }
        phones.push(text);
    }
    let mut name = person_name(card);
    if name.len() > MAX_DUP_NAME_BYTES {
        let mut end = MAX_DUP_NAME_BYTES;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
    }
    DupIndex {
        name,
        phones: phones.join("\n"),
        changed: revised(raw).map(|(date, _)| date),
    }
}

/// A person compared, from its index: item `id` at `key`, what
/// [`DupIndex`] holds, and its addresses (key and as written, each once).
pub(crate) fn indexed_candidate(
    id: DavItemId,
    key: &str,
    dup: &DupIndex,
    emails: Vec<(String, String)>,
) -> Candidate {
    let folded = name_key(&dup.name);
    let mut phones: Vec<(String, String)> = Vec::new();
    for text in dup.phones.lines() {
        if let Some(k) = phone_key(text) {
            if !phones
                .iter()
                .any(|(_, x)| phone_match(x, text) <= PhoneMatch::Equal)
            {
                phones.push((k, text.to_owned()));
            }
        }
    }
    Candidate {
        id,
        key: key.to_owned(),
        name: dup.name.clone(),
        name_key: (folded.chars().count() >= 2).then_some(folded),
        emails,
        phones,
    }
}

/// The card `raw` of item `id` (at `key`) as a [`Candidate`]; `None` for a
/// list or a card that cannot be read (tests: the engine compares the
/// index, [`indexed_candidate`]).
#[cfg(test)]
pub(crate) fn candidate(id: DavItemId, key: &str, raw: &[u8]) -> Option<Candidate> {
    let ReadCard::Card(card) = read_card(raw, false) else {
        return None;
    };
    if card.kind == super::vcard::CardKind::Group {
        return None;
    }
    let mut emails: Vec<(String, String)> = Vec::new();
    for e in &card.emails {
        let k = address_key(&e.address);
        if !emails.iter().any(|(x, _)| *x == k) {
            emails.push((k, e.address.clone()));
        }
    }
    Some(indexed_candidate(id, key, &dup_index(&card, raw), emails))
}

/// A group found: indexes into the candidates, in their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundGroup {
    pub reason: MatchReason,
    /// The value they share, as the first of them writes it.
    pub value: String,
    pub members: Vec<usize>,
    /// Every pair of it was marked Not The Same Person.
    pub hidden: bool,
}

/// A pair of item keys in a fixed order (Not The Same Person).
pub(crate) fn pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

/// Union-find over `n` items.
struct Sets(Vec<usize>);

impl Sets {
    fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while let Some(&p) = self.0.get(i) {
            if p == i {
                break;
            }
            let grand = self.0.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.0.get_mut(i) {
                *slot = grand;
            }
            i = p;
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            if let Some(slot) = self.0.get_mut(hi) {
                *slot = lo;
            }
        }
    }
}

/// The groups of `people`: joined by every pair sharing a value, except the
/// `hidden` pairs (Not The Same Person); then the groups those hidden pairs
/// alone would make (marked `hidden`). Likely groups first, then in the
/// people's order.
pub(crate) fn find_groups(
    people: &[Candidate],
    hidden: &HashSet<(String, String)>,
) -> Vec<FoundGroup> {
    // Every value shared by 2 to MAX_SHARED_VALUE people.
    let mut by_value: HashMap<(MatchReason, &str), Vec<usize>> = HashMap::new();
    // Phone numbers by their last nine digits: only those are compared in
    // full ([`phone_match`]).
    let mut by_phone: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
    for (i, p) in people.iter().enumerate() {
        for (k, _) in &p.emails {
            by_value.entry((MatchReason::Email, k)).or_default().push(i);
        }
        for (k, text) in &p.phones {
            by_phone.entry(k).or_default().push((i, text));
        }
        if let Some(k) = &p.name_key {
            by_value.entry((MatchReason::Name, k)).or_default().push(i);
        }
    }
    // The edges, each pair once with its strongest reason.
    let mut edges: HashMap<(usize, usize), (MatchReason, String)> = HashMap::new();
    let mut add_edge = |a: usize, b: usize, reason: MatchReason, value: String| {
        edges
            .entry((a.min(b), a.max(b)))
            .and_modify(|e| {
                if (reason, &value) < (e.0, &e.1) {
                    *e = (reason, value.clone());
                }
            })
            .or_insert((reason, value));
    };
    let mut keys: Vec<_> = by_value
        .into_iter()
        .filter(|(_, v)| v.len() >= 2 && v.len() <= MAX_SHARED_VALUE)
        .collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    for ((reason, key), members) in keys {
        for (x, &a) in members.iter().enumerate() {
            for &b in members.iter().skip(x + 1) {
                if a != b {
                    add_edge(a, b, reason, shown_value(people.get(a), reason, key));
                }
            }
        }
    }
    let mut buckets: Vec<_> = by_phone.into_values().collect();
    buckets.sort();
    for numbers in buckets {
        let mut whose: Vec<usize> = numbers.iter().map(|(i, _)| *i).collect();
        whose.dedup();
        if whose.len() < 2 || whose.len() > MAX_SHARED_VALUE {
            continue;
        }
        for (x, &(a, text_a)) in numbers.iter().enumerate() {
            for &(b, text_b) in numbers.iter().skip(x + 1) {
                if a == b {
                    continue;
                }
                let reason = match phone_match(text_a, text_b) {
                    PhoneMatch::Same | PhoneMatch::Equal => MatchReason::Phone,
                    PhoneMatch::Alike => MatchReason::PhoneAlike,
                    PhoneMatch::Different => continue,
                };
                add_edge(a, b, reason, text_a.to_owned());
            }
        }
    }
    let is_hidden = |a: usize, b: usize| match (people.get(a), people.get(b)) {
        (Some(x), Some(y)) => hidden.contains(&pair(&x.key, &y.key)),
        _ => false,
    };
    let mut shown = Sets::new(people.len());
    for &(a, b) in edges.keys() {
        if !is_hidden(a, b) {
            shown.join(a, b);
        }
    }
    let mut out = collect(
        &mut shown,
        &edges,
        people.len(),
        |a, b| !is_hidden(a, b),
        false,
    );
    // Hidden pairs whose two people are not in one shown group already.
    let roots: Vec<usize> = (0..people.len()).map(|i| shown.find(i)).collect();
    let apart = |a: usize, b: usize| roots.get(a) != roots.get(b);
    let mut gone = Sets::new(people.len());
    let mut any = false;
    for &(a, b) in edges.keys() {
        if is_hidden(a, b) && apart(a, b) {
            gone.join(a, b);
            any = true;
        }
    }
    if any {
        let mut hidden_groups = collect(
            &mut gone,
            &edges,
            people.len(),
            |a, b| is_hidden(a, b) && apart(a, b),
            true,
        );
        out.append(&mut hidden_groups);
    }
    out.sort_by_key(|g| (g.hidden, !g.reason.likely(), g.members.first().copied()));
    out
}

/// The value a person writes for a shared key (the key itself if not found).
fn shown_value(person: Option<&Candidate>, reason: MatchReason, key: &str) -> String {
    let Some(p) = person else {
        return key.to_owned();
    };
    match reason {
        MatchReason::Email => p
            .emails
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone()),
        MatchReason::Phone | MatchReason::PhoneAlike => p
            .phones
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone()),
        MatchReason::Name => Some(p.name.clone()),
    }
    .unwrap_or_else(|| key.to_owned())
}

/// The sets of `sets` with two or more members, each with the strongest
/// reason of its edges that `counts`.
fn collect(
    sets: &mut Sets,
    edges: &HashMap<(usize, usize), (MatchReason, String)>,
    n: usize,
    counts: impl Fn(usize, usize) -> bool,
    hidden: bool,
) -> Vec<FoundGroup> {
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        members.entry(sets.find(i)).or_default().push(i);
    }
    let mut out = Vec::new();
    for (root, list) in members {
        if list.len() < 2 {
            continue;
        }
        let best = edges
            .iter()
            .filter(|((a, b), _)| counts(*a, *b) && sets.find(*a) == root)
            .min_by(|x, y| (x.1 .0, x.0).cmp(&(y.1 .0, y.0)))
            .map(|(_, e)| e.clone());
        let Some((reason, value)) = best else {
            continue;
        };
        out.push(FoundGroup {
            reason,
            value,
            members: list,
            hidden,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Merging
// ---------------------------------------------------------------------------

/// Which contact each field of the merged contact comes from (decision 13);
/// `None` is the kept contact's own. Emails, phones, postal addresses and
/// websites are always joined.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeChoices {
    /// Given, family and middle names (and the shown name).
    pub name: Option<DavItemId>,
    /// The nickname.
    pub nickname: Option<DavItemId>,
    /// Company and job title together.
    pub company: Option<DavItemId>,
    /// The birthday.
    pub birthday: Option<DavItemId>,
    /// The note (unless `both_notes`).
    pub note: Option<DavItemId>,
    /// Every note, one after the other (each once).
    pub both_notes: bool,
    /// The photo (kept as it is written).
    pub photo: Option<DavItemId>,
}

/// A merge asked for (decision 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    /// The contact kept (changed in place).
    pub keep: DavItemId,
    /// The others (1 to 4).
    pub others: Vec<DavItemId>,
    /// The version of every contact as shown: a newer one stops the merge
    /// before anything is written.
    pub revisions: Vec<(DavItemId, String)>,
    /// What the kept contact takes from whom.
    pub choices: MergeChoices,
    /// Copy Details Into: only the kept contact changes; the others (of a
    /// read-only book or another account) stay as they are.
    pub copy_only: bool,
}

// ---------------------------------------------------------------------------
// Answers
// ---------------------------------------------------------------------------

/// A contact of a duplicate group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateContact {
    /// As listed.
    pub summary: super::ContactSummary,
    /// Its address book's name.
    pub book_name: String,
    /// Its first phone number, as written.
    pub phone: Option<String>,
    /// The date of its last change (`REV`, `YYYY-MM-DD`), if the card says.
    pub changed: Option<String>,
}

/// Contacts that may be the same person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    /// Why they are grouped (the strongest reason of the group).
    pub reason: MatchReason,
    /// The value they share, as the first writes it.
    pub value: String,
    /// The contacts (at most [`MAX_GROUP_CONTACTS`]).
    pub contacts: Vec<DuplicateContact>,
    /// Contacts of the group past [`MAX_GROUP_CONTACTS`].
    pub more: u32,
    /// Marked Not The Same Person (answered only when asked for).
    pub hidden: bool,
}

/// The possible duplicates of one account
/// ([`crate::OwnerHandle::contact_duplicates`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duplicates {
    /// The groups, Likely first (hidden ones last, when asked for).
    pub groups: Vec<DuplicateGroup>,
    /// Groups marked Not The Same Person.
    pub hidden: u32,
    /// People compared.
    pub compared: u32,
    /// People of the account past [`MAX_DUPLICATE_CONTACTS`], not compared.
    pub not_compared: u32,
    /// Address books compared.
    pub books: u32,
    /// When the account's address books were last synced (the latest).
    pub synced_at: Option<i64>,
}

/// Why contacts cannot be merged (decision 12): Copy Details Into is
/// offered instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeBlock {
    /// They are of different mail accounts.
    Accounts,
    /// One is in an address book shared read-only.
    ReadOnly,
}

impl MergeBlock {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            MergeBlock::Accounts => "accounts",
            MergeBlock::ReadOnly => "read_only",
        }
    }
}

/// One contact of a merge to choose from.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeSide {
    /// The contact as stored now (fields, version, photo, …).
    pub contact: super::ContactCard,
    /// The lists of its address book that name it.
    pub lists: Vec<super::ContactSummary>,
    /// Its address book is the account's own (Personal) one.
    pub personal: bool,
    /// The date of its last change (`REV`), if the card says.
    pub changed: Option<String>,
}

/// What the merge dialog starts from ([`crate::OwnerHandle::merge_preview`]).
#[derive(Debug, Clone, PartialEq)]
pub struct MergePreview {
    /// The contacts, in the order asked.
    pub sides: Vec<MergeSide>,
    /// The one kept unless the person picks another: one in the account's
    /// own book, then the one changed most recently.
    pub keep: DavItemId,
    /// Why they cannot be merged (Copy Details Into instead).
    pub blocked: Option<MergeBlock>,
}

/// A step of a merge (decision 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// Copies of the originals kept under Recently Deleted.
    Copies,
    /// The kept contact saved.
    Save,
    /// A list pointed to the kept contact.
    List,
    /// A merged-away contact moved to Recently Deleted.
    Delete,
}

impl StepKind {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            StepKind::Copies => "copies",
            StepKind::Save => "save",
            StepKind::List => "list",
            StepKind::Delete => "delete",
        }
    }
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    /// Done.
    Done,
    /// Changed on the server since it was read: not written.
    Changed,
    /// No longer on the server.
    Gone,
    /// The server could not be reached or did not answer.
    Unavailable,
    /// Not tried: a step before it did not finish.
    NotTried,
    /// A list WeMailIt could not change: left as it is, still naming the
    /// merged-away contact ([`MergeStep::reason`] says why). Never counted
    /// as done.
    Skipped,
}

/// Why a merge left a list as it is ([`StepState::Skipped`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepReason {
    /// The list is in a book shared read only.
    ReadOnly,
    /// The server gave the list no version to write over.
    NoVersion,
    /// The list is past what WeMailIt changes (members, size).
    TooLarge,
    /// The list is written in a way WeMailIt does not change.
    NotEditable,
    /// The list (of another address book) names the contact by address, and
    /// the merged contact has no address for it: the member stays as it was.
    NoAddress,
}

impl StepReason {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            StepReason::ReadOnly => "read_only",
            StepReason::NoVersion => "no_version",
            StepReason::TooLarge => "too_large",
            StepReason::NotEditable => "not_editable",
            StepReason::NoAddress => "no_address",
        }
    }

    /// The reason named `s` ([`StepReason::as_str`]).
    pub(crate) fn of(s: &str) -> Option<Self> {
        [
            StepReason::ReadOnly,
            StepReason::NoVersion,
            StepReason::TooLarge,
            StepReason::NotEditable,
            StepReason::NoAddress,
        ]
        .into_iter()
        .find(|r| r.as_str() == s)
    }
}

impl StepState {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            StepState::Done => "done",
            StepState::Changed => "changed",
            StepState::Gone => "gone",
            StepState::Unavailable => "unavailable",
            StepState::NotTried => "not_tried",
            StepState::Skipped => "skipped",
        }
    }
}

/// One step and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeStep {
    /// Which step.
    pub kind: StepKind,
    /// The contact or list it is about (empty for the copies).
    pub name: String,
    /// How it ended.
    pub state: StepState,
    /// Why a list was left as it is ([`StepState::Skipped`] only).
    pub reason: Option<StepReason>,
}

/// A merge that started writing ([`MergeResult::Run`]).
#[derive(Debug, Clone, PartialEq)]
pub struct MergeRun {
    /// The merge (for Undo and Try Again).
    pub merge: i64,
    /// The kept contact as stored now, if it could be read.
    pub contact: Option<super::ContactCard>,
    /// Every step, in order.
    pub steps: Vec<MergeStep>,
    /// Every step done.
    pub finished: bool,
    /// Lines WeMailIt cannot show that the kept contact gained.
    pub unknown_added: u32,
    /// The kept contact's account (for the audit log).
    pub account: crate::model::AccountId,
    /// The kept contact's address book (for the audit log).
    pub book: crate::model::DavCollectionId,
}

/// What a merge ended with.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // one per request
pub enum MergeResult {
    /// Copies kept and the steps tried (all done, or stopped at one).
    Run(MergeRun),
    /// A contact changed on the server since it was shown (or is gone):
    /// nothing was merged. The contacts as stored now.
    Changed(Vec<super::ContactCard>),
    /// Something to fix first (nothing was written).
    Invalid(Vec<FieldProblem>),
}

/// What Undo did to one part of a merge (decision 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoState {
    /// Put back as it was.
    Restored,
    /// Nothing to put back: the merge never changed it.
    Untouched,
    /// Changed on the server since the merge: left as it is (its copy stays
    /// under Recently Deleted).
    Changed,
    /// Gone from the server, or its address book is (its copy stays).
    Gone,
    /// Something is at its place already (its copy stays).
    Exists,
    /// The server could not be reached (its copy stays).
    Unavailable,
}

impl UndoState {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            UndoState::Restored => "restored",
            UndoState::Untouched => "untouched",
            UndoState::Changed => "changed",
            UndoState::Gone => "gone",
            UndoState::Exists => "exists",
            UndoState::Unavailable => "unavailable",
        }
    }
}

/// One part of a merge undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoPart {
    /// The kept contact, a list, or a merged-away contact.
    pub kind: StepKind,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub state: UndoState,
}

/// What undoing a merge did ([`crate::OwnerHandle::undo_merge`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeUndo {
    /// Every part, merged-away contacts first, then lists, then the kept
    /// contact.
    pub parts: Vec<UndoPart>,
    /// The account (for the audit log).
    pub account: crate::model::AccountId,
}

/// A card to merge: its id and stored text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Source<'a> {
    pub id: DavItemId,
    pub raw: &'a [u8],
}

/// What [`merged_card`] gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Built {
    /// The kept card's new text, and how many lines it gained that
    /// WeMailIt cannot show.
    Card { body: Vec<u8>, unknown_added: u32 },
    /// The kept card already holds everything.
    Unchanged,
    /// Something to fix (too many emails, a note too long, …).
    Invalid(Vec<FieldProblem>),
    /// A card WeMailIt does not change (the kept one), or cannot read.
    Refused(NotEditable),
}

/// Whether two postal addresses are the same place: each part the same,
/// ignoring upper and lower case and spaces around it (review L7, as the
/// Result row counts them).
fn same_place(a: &edit::AddressEntry, b: &edit::AddressEntry) -> bool {
    let same = |x: &str, y: &str| x.trim().to_lowercase() == y.trim().to_lowercase();
    same(&a.street, &b.street)
        && same(&a.locality, &b.locality)
        && same(&a.region, &b.region)
        && same(&a.code, &b.code)
        && same(&a.country, &b.country)
}

/// The highest `N` of the groups named `itemN` (any case) in `lines`.
fn last_item_group(lines: &[CardLine]) -> u32 {
    lines
        .iter()
        .filter_map(|l| l.group.as_deref())
        .filter_map(|g| {
            g.get(..4)
                .filter(|p| p.eq_ignore_ascii_case("item"))
                .and_then(|_| g.get(4..))
                .and_then(|n| n.parse::<u32>().ok())
        })
        .max()
        .unwrap_or(0)
}

/// Properties a vCard 4 card holds at most once that WeMailIt does not show
/// (review L5): another contact's is not added when the kept card has one.
const AT_MOST_ONCE: &[&str] = &["ANNIVERSARY", "GENDER", "X-ANNIVERSARY", "X-GENDER"];

/// vCard 3 properties that vCard 4 dropped (review L5): never added to a
/// vCard 4 card.
const ONLY_V3: &[&str] = &["LABEL", "AGENT", "NAME", "MAILER", "CLASS", "SORT-STRING"];

/// Whether property `name` (upper case) says how to show or sort the name
/// (review L5): it belongs with the name and moves only when that name is
/// chosen.
fn is_name_hint(name: &str) -> bool {
    matches!(name, "X-ABSHOWAS" | "SORT-STRING" | "X-EVOLUTION-FILE-AS")
        || name.starts_with("X-PHONETIC-")
}

/// Line `text` (without its group) to compare by: the property name,
/// parameters in a fixed order with their names and values upper case, and
/// the value as written, so lines that differ only in the case or order of
/// their parameters are one (review L5). A line that does not parse is
/// compared as written.
fn line_key(text: &str) -> String {
    let Some(line) = parse_line(text) else {
        return text.to_owned();
    };
    let mut params: Vec<String> = line
        .params
        .iter()
        .map(|p| {
            let mut values: Vec<String> = p.values.iter().map(|v| v.to_uppercase()).collect();
            values.sort();
            format!("{}={}", p.name.to_ascii_uppercase(), values.join(","))
        })
        .collect();
    params.sort();
    format!("{};{}:{}", line.name, params.join(";"), line.value)
}

/// What the kept card holds, for [`unknown_lines`].
struct Kept {
    /// Its lines without their group ([`line_key`]), and those added.
    keys: HashSet<String>,
    /// Its property names (upper case), and those added.
    names: HashSet<String>,
    /// Whether it is a vCard 4 card.
    v4: bool,
}

impl Kept {
    /// Whether line `l` of another card may be added (by its kind; whether
    /// the kept card has it already is asked apart).
    fn takes(&self, l: &CardLine) -> bool {
        let name = l.name.as_str();
        !(is_name_hint(name)
            || (self.v4 && ONLY_V3.contains(&name))
            || (AT_MOST_ONCE.contains(&name) && self.names.contains(name)))
    }
}

/// The lines of `other` that WeMailIt cannot show and that the kept card
/// lacks, as written (decision 14). A group (`item3.`) whose lines are all
/// such is copied whole under a group name the kept card does not use; a
/// group holding a field WeMailIt shows (an email with its label) is left:
/// that field is joined already. Name hints, properties held at most once
/// that the kept card has, and vCard 3 properties in a vCard 4 card are
/// left out (review L5).
fn unknown_lines(other: &[CardLine], kept: &mut Kept, next_group: &mut u32) -> Vec<String> {
    let upper = |g: &str| g.to_ascii_uppercase();
    let shown_groups: HashSet<String> = other
        .iter()
        .filter(|l| SHOWN.contains(&l.name.as_str()))
        .filter_map(|l| l.group.as_deref().map(upper))
        .collect();
    let mut done_groups: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for line in other {
        let name = line.name.as_str();
        if name.is_empty() || SHOWN.contains(&name) || BOOKKEEPING.contains(&name) {
            continue;
        }
        match line.group.as_deref() {
            None => {
                if kept.takes(line) && kept.keys.insert(line_key(&line.text)) {
                    kept.names.insert(line.name.clone());
                    out.push(line.text.clone());
                }
            }
            Some(g) => {
                let g_up = upper(g);
                if shown_groups.contains(&g_up) || !done_groups.insert(g_up.clone()) {
                    continue;
                }
                let members: Vec<&CardLine> = other
                    .iter()
                    .filter(|l| l.group.as_deref().map(upper).as_deref() == Some(g_up.as_str()))
                    .collect();
                let had = members.iter().any(|l| {
                    !BOOKKEEPING.contains(&l.name.as_str())
                        && (kept.keys.contains(&line_key(l.ungrouped())) || !kept.takes(l))
                });
                if had {
                    continue;
                }
                *next_group += 1;
                let new_group = format!("item{next_group}");
                for l in members {
                    kept.keys.insert(line_key(l.ungrouped()));
                    kept.names.insert(l.name.clone());
                    out.push(format!("{new_group}.{}", l.ungrouped()));
                }
            }
        }
    }
    out
}

/// The kept card `kept` with what it takes from `others` (decisions 13 and
/// 14), at `now` (Unix seconds). The kept card is changed line by line: its
/// own lines WeMailIt cannot show stay byte for byte.
#[allow(clippy::too_many_lines)] // one step per field, in order
pub(crate) fn merged_card(
    kept: Source<'_>,
    others: &[Source<'_>],
    choices: &MergeChoices,
    now: i64,
) -> Built {
    let stored = match edit::editor_fields(kept.raw) {
        Ok(stored) => stored,
        Err(why) => return Built::Refused(why),
    };
    let ReadCard::Card(kept_card) = read_card(kept.raw, false) else {
        return Built::Refused(NotEditable::Unreadable);
    };
    let mut cards: Vec<(DavItemId, Box<Card>, ContactFields)> = Vec::with_capacity(others.len());
    for o in others {
        let ReadCard::Card(card) = read_card(o.raw, false) else {
            return Built::Refused(NotEditable::Unreadable);
        };
        // The stored values, as for the kept card (review L4): a chosen note
        // or name is written as the other card holds it, not as shown.
        let fields = match edit::editor_fields(o.raw) {
            Ok(stored) => stored.fields,
            Err(_) => ContactFields::of_card(&card).normalized(),
        };
        cards.push((o.id, card, fields));
    }
    let from = |choice: Option<DavItemId>| -> Option<usize> {
        choice.and_then(|id| cards.iter().position(|(c, _, _)| *c == id))
    };

    let mut target = stored.fields.clone();
    if let Some(i) = from(choices.name) {
        if let Some((_, _, f)) = cards.get(i) {
            target.given.clone_from(&f.given);
            target.family.clone_from(&f.family);
            target.additional.clone_from(&f.additional);
        }
    }
    if let Some((_, _, f)) = from(choices.nickname).and_then(|i| cards.get(i)) {
        target.nickname.clone_from(&f.nickname);
    }
    if let Some((_, _, f)) = from(choices.company).and_then(|i| cards.get(i)) {
        target.company.clone_from(&f.company);
        target.title.clone_from(&f.title);
    }
    if let Some((_, _, f)) = from(choices.birthday).and_then(|i| cards.get(i)) {
        target.birthday = f.birthday;
    }
    if choices.both_notes {
        let mut notes: Vec<String> = Vec::new();
        for note in
            std::iter::once(&stored.fields.note).chain(cards.iter().map(|(_, _, f)| &f.note))
        {
            let note = note.trim();
            if !note.is_empty() && !notes.iter().any(|n| n == note) {
                notes.push(note.to_owned());
            }
        }
        target.note = notes.join("\n\n");
    } else if let Some((_, _, f)) = from(choices.note).and_then(|i| cards.get(i)) {
        target.note.clone_from(&f.note);
    }
    for (_, _, f) in &cards {
        for e in &f.emails {
            let k = address_key(&e.value);
            if !target.emails.iter().any(|x| address_key(&x.value) == k) {
                target.emails.push(e.clone());
            }
        }
        for p in &f.phones {
            // Dropped only when it is the same number (review M2): numbers
            // that are only alike are both kept.
            let same = |x: &edit::FieldEntry| phone_match(&x.value, &p.value) <= PhoneMatch::Equal;
            if !target.phones.iter().any(same) {
                target.phones.push(p.clone());
            }
        }
        for a in &f.addresses {
            if !target.addresses.iter().any(|x| same_place(x, a)) {
                target.addresses.push(a.clone());
            }
        }
    }
    let problems = edit::check(Some(&stored), &target, edit::year_of(now));
    if !problems.is_empty() {
        return Built::Invalid(problems);
    }
    let body = match edit::apply(kept.raw, &stored.fields, &target, now) {
        Ok(Applied::Changed(body)) => body,
        Ok(Applied::Unchanged) => kept.raw.to_vec(),
        Err(why) => return Built::Refused(why),
    };

    // What the fields do not carry: the shown name, the photo, the other
    // websites, and the lines WeMailIt cannot show.
    let mut drop: Vec<String> = Vec::new();
    let mut add: Vec<String> = Vec::new();
    let Some(kept_lines) = edit::content_lines(kept.raw) else {
        return Built::Refused(NotEditable::Unreadable);
    };
    let mut other_lines: Vec<Vec<CardLine>> = Vec::with_capacity(others.len());
    for o in others {
        let Some(lines) = edit::content_lines(o.raw) else {
            return Built::Refused(NotEditable::Unreadable);
        };
        other_lines.push(lines);
    }
    // The card whose name was taken, when it is another name than the kept
    // card's: its name hints come along (review L5).
    let mut hints_from: Option<usize> = None;
    if let Some(i) = from(choices.name) {
        // The chosen name whole (review L6): its `N` with prefix and suffix,
        // and every `FN` with its `ALTID`/`LANGUAGE` alternatives, as
        // written; the kept card's name hints go with its name.
        let written = |lines: &[CardLine], name: &str| -> Vec<String> {
            lines
                .iter()
                .filter(|l| l.name == name)
                .map(|l| l.ungrouped().to_owned())
                .collect()
        };
        let lines = other_lines.get(i).map_or(&[][..], Vec::as_slice);
        let fns = written(lines, "FN");
        let ns = written(lines, "N");
        let mut replaced = false;
        if !fns.is_empty() && fns != written(&kept_lines, "FN") {
            drop.push("FN".to_owned());
            add.extend(fns);
            replaced = true;
        } else if fns.is_empty() {
            if let Some((_, card, _)) = cards.get(i) {
                let wanted = card.formatted_name.trim();
                let now_shown = match read_card(&body, false) {
                    ReadCard::Card(c) => c.formatted_name,
                    ReadCard::Unreadable(_) => String::new(),
                };
                if !wanted.is_empty() && wanted != now_shown {
                    drop.push("FN".to_owned());
                    add.push(format!("FN:{}", escape(wanted)));
                    replaced = true;
                }
            }
        }
        if !ns.is_empty() && ns != written(&kept_lines, "N") {
            drop.push("N".to_owned());
            add.extend(ns);
            replaced = true;
        }
        if replaced {
            hints_from = Some(i);
            for l in &kept_lines {
                if is_name_hint(&l.name) && !drop.contains(&l.name) {
                    drop.push(l.name.clone());
                }
            }
        }
    }
    if let Some(i) = from(choices.photo) {
        let version = cards.get(i).map(|(_, c, _)| c.version);
        if let Some(photo) = other_lines
            .get(i)
            .and_then(|lines| lines.iter().find(|l| l.name == "PHOTO"))
        {
            let text = photo.ungrouped();
            // In the kept card's form when the versions differ (review M7).
            let line = match (kept_card.version, version) {
                (CardVersion::V4, Some(v)) if v != CardVersion::V4 => photo_for(text, true),
                (CardVersion::V3, Some(CardVersion::V4)) => photo_for(text, false),
                _ => Some(text.to_owned()),
            };
            if let Some(line) = line {
                drop.push("PHOTO".to_owned());
                add.push(line);
            }
        }
    }
    let mut websites: Vec<String> = kept_card.websites.clone();
    for (_, card, _) in &cards {
        for url in &card.websites {
            if !websites.contains(url) {
                websites.push(url.clone());
                add.push(format!("URL:{url}"));
            }
        }
    }
    let mut known = Kept {
        keys: kept_lines.iter().map(|l| line_key(l.ungrouped())).collect(),
        names: kept_lines.iter().map(|l| l.name.clone()).collect(),
        v4: kept_card.version == CardVersion::V4,
    };
    let mut next_group = std::iter::once(&kept_lines)
        .chain(other_lines.iter())
        .map(|l| last_item_group(l))
        .max()
        .unwrap_or(0);
    let mut unknown_added: u32 = 0;
    for (i, lines) in other_lines.iter().enumerate() {
        let mut found = unknown_lines(lines, &mut known, &mut next_group);
        if hints_from == Some(i) {
            // The chosen name's hints, as written (ungrouped).
            found.extend(
                lines
                    .iter()
                    .filter(|l| is_name_hint(&l.name))
                    .map(|l| l.ungrouped().to_owned()),
            );
        }
        unknown_added =
            unknown_added.saturating_add(u32::try_from(found.len()).unwrap_or(u32::MAX));
        add.extend(found);
    }
    let body = if drop.is_empty() && add.is_empty() {
        body
    } else {
        let drop: Vec<&str> = drop.iter().map(String::as_str).collect();
        match edit::with_lines(&body, &drop, &add, now) {
            Some(body) => body,
            None => return Built::Refused(NotEditable::Unreadable),
        }
    };
    if body.len() > MAX_CARD_BYTES {
        return Built::Invalid(vec![edit::too_large()]);
    }
    if body == kept.raw {
        return Built::Unchanged;
    }
    Built::Card {
        body,
        unknown_added,
    }
}

/// The photo line `text` (without its group) in the form of a vCard 4
/// (`v4`) or vCard 3 card (review M7): vCard 4 has no `ENCODING` and wants
/// a URI (`data:image/jpeg;base64,…`); vCard 3 writes inline pictures as
/// `ENCODING=b;TYPE=JPEG` and links with `VALUE=uri`. `None` when it cannot
/// be read (the kept card's photo then stays).
pub(crate) fn photo_for(text: &str, v4: bool) -> Option<String> {
    let line = parse_line(text)?;
    let value = line.value.trim();
    if value.is_empty() {
        return None;
    }
    let binary = line
        .param("ENCODING")
        .iter()
        .any(|e| e == "b" || e == "base64");
    let media_ok = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '-' | '.'))
    };
    if v4 {
        if !binary {
            return Some(format!("PHOTO:{value}"));
        }
        let media = match line.param("TYPE").into_iter().find(|t| media_ok(t)) {
            Some(t) if t.contains('/') => t,
            Some(t) => format!("image/{t}"),
            None => "image/jpeg".to_owned(),
        };
        let data: String = value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        return Some(format!("PHOTO:data:{media};base64,{data}"));
    }
    if binary {
        return Some(text.to_owned());
    }
    let Some(rest) = value
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("data:"))
        .and_then(|_| value.get(5..))
    else {
        return Some(format!("PHOTO;VALUE=uri:{value}"));
    };
    let (head, data) = rest.split_once(',')?;
    let mut parts = head.split(';');
    let media = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if !parts.any(|p| p.trim().eq_ignore_ascii_case("base64")) {
        return None;
    }
    let kind = media
        .strip_prefix("image/")
        .filter(|t| media_ok(t))
        .unwrap_or("jpeg")
        .to_ascii_uppercase();
    Some(format!("PHOTO;ENCODING=b;TYPE={kind}:{data}"))
}

/// The date of a card's `REV` (`YYYY-MM-DD`), and its digits for ordering;
/// `None` when it has none.
pub(crate) fn revised(raw: &[u8]) -> Option<(String, String)> {
    let lines = edit::content_lines(raw)?;
    let rev = lines.iter().find(|l| l.name == "REV")?;
    let value = super::vcard::parse_line(&rev.text)?.value;
    let digits: String = value
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .collect();
    let date = digits.get(..8)?;
    Some((
        format!("{}-{}-{}", date.get(..4)?, date.get(4..6)?, date.get(6..8)?),
        digits,
    ))
}
