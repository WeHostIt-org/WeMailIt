//! Writing cards (Contacts round two): the editor's fields, their checks,
//! and the change written line by line into the stored card text.
//!
//! - **Line by line.** A change is the difference between the fields the
//!   stored card reads as ([`editor_fields`]) and the fields saved. Only the
//!   lines that hold an edited value are rewritten; every other line
//!   (unknown properties, parameters, groups, photos, `X-` fields, the
//!   order) is copied byte for byte. A card is never generated again from
//!   the fields.
//! - **Which line is which** is decided by the reader itself
//!   ([`super::vcard::read_card`] on the one line, with its version and its
//!   group's `X-ABLabel`), so a line is matched to the value the editor
//!   showed exactly as it was read. Each line is matched at most once in a
//!   save: removing one of two equal phone numbers removes one line.
//! - **What the card already has** (which values skip the format checks,
//!   which custom labels may be kept, which fields are locked) is the stored
//!   card's, never the client's word.
//! - **New cards** are vCard 3.0 with `UID`, `FN`, `N`, `PRODID` and `REV`;
//!   an existing card is written back in its own version (3.0 or 4.0 only:
//!   anything else is not editable, [`NotEditable`]).
//! - **No line injection.** Values are escaped (`\`, `,`, `;`, line breaks),
//!   control, direction-changing and Unicode line-separator characters are
//!   refused by [`check`] (and replaced if one ever got here), and every line
//!   written is folded at 75 octets on character boundaries.
//! - **Bounded work.** A card with more than [`MAX_EDIT_LINES`] lines, or
//!   more than [`MAX_EDIT_PROPERTY_LINES`] lines of one property the editor
//!   changes, is not edited ([`NotEditable::TooLarge`]); each line is read
//!   once per save, and a save stops at a work budget and a deadline.
//!
//! Nothing here panics on any input: slicing is by checked positions only.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::vcard::{
    days_in, dial_form, parse_line, read_card, split_escaped, split_unquoted, unescape,
    usable_address, website, Birthday, Card, CardAddress, CardVersion, Label, LabelKind, ReadCard,
    MAX_ENTRIES, MAX_NOTE_CHARS, MAX_TEXT_CHARS, MAX_URL_CHARS,
};
use crate::dav::MAX_ITEM_BYTES;

/// Most characters of an email address.
pub const MAX_EMAIL_CHARS: usize = 254;
/// Most characters of a phone number.
pub const MAX_PHONE_CHARS: usize = 100;
/// Most characters of a street (several lines).
pub const MAX_STREET_CHARS: usize = 3_000;
/// Most bytes of a card WeMailIt writes (the most it stores of one item).
pub const MAX_CARD_BYTES: usize = MAX_ITEM_BYTES;
/// The first year a birthday may have.
pub const FIRST_YEAR: u16 = 1900;
/// The `PRODID` of a new card.
pub const PRODID: &str = "-//WeMailIt//WeMailIt//EN";
/// Most content lines of a card WeMailIt changes.
pub const MAX_EDIT_LINES: usize = 2_000;
/// Most lines of one property the editor changes (`EMAIL`, `TEL`, …).
pub const MAX_EDIT_PROPERTY_LINES: usize = 200;
/// Most units of work of one change (a line read, a line walked).
pub const MAX_EDIT_WORK: u64 = 200_000;
/// Longest one change may take on the blocking pool.
const MAX_EDIT_TIME: Duration = Duration::from_secs(2);
/// Most characters of a street read from a card (three parts and two
/// line breaks).
const MAX_READ_STREET_CHARS: usize = 3 * MAX_TEXT_CHARS + 2;
/// Most characters of a custom label in `base`.
const MAX_LABEL_CHARS: usize = 200;
/// Most octets of a line written (RFC 6350 3.2, RFC 2426 2.6).
const FOLD_OCTETS: usize = 75;

/// An email address or phone number as the editor holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEntry {
    /// The label.
    pub label: Label,
    /// The address or number.
    pub value: String,
}

/// A postal address as the editor holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressEntry {
    /// The label.
    pub label: Label,
    /// Street lines.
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

impl AddressEntry {
    fn is_empty(&self) -> bool {
        self.street.trim().is_empty()
            && self.locality.trim().is_empty()
            && self.region.trim().is_empty()
            && self.code.trim().is_empty()
            && self.country.trim().is_empty()
    }

    fn same_place(&self, other: &Self) -> bool {
        self.street == other.street
            && self.locality == other.locality
            && self.region == other.region
            && self.code == other.code
            && self.country == other.country
    }

    fn normalized(&self) -> Self {
        Self {
            label: clean_label(&self.label),
            street: multiline(&self.street),
            locality: self.locality.trim().to_owned(),
            region: self.region.trim().to_owned(),
            code: self.code.trim().to_owned(),
            country: self.country.trim().to_owned(),
        }
    }
}

/// The fields of the contact editor: what WeMailIt reads of a card
/// ([`Card`]) that can be changed. The website is the card's first one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactFields {
    /// Given name.
    pub given: String,
    /// Family name.
    pub family: String,
    /// Middle names.
    pub additional: String,
    /// Nickname (the first).
    pub nickname: String,
    /// Company.
    pub company: String,
    /// Job title.
    pub title: String,
    /// Email addresses.
    pub emails: Vec<FieldEntry>,
    /// Phone numbers.
    pub phones: Vec<FieldEntry>,
    /// Postal addresses.
    pub addresses: Vec<AddressEntry>,
    /// Birthday.
    pub birthday: Option<Birthday>,
    /// Website (empty: none).
    pub website: String,
    /// Notes.
    pub note: String,
}

impl ContactFields {
    /// The fields of a card as read (the note as shown; [`editor_fields`]
    /// gives the note as stored).
    pub fn of_card(card: &Card) -> Self {
        Self {
            given: card.name.given.clone(),
            family: card.name.family.clone(),
            additional: card.name.additional.clone(),
            nickname: card.nickname.clone(),
            company: card.company.clone(),
            title: card.title.clone(),
            emails: card
                .emails
                .iter()
                .map(|e| FieldEntry {
                    label: e.label.clone(),
                    value: e.address.clone(),
                })
                .collect(),
            phones: card
                .phones
                .iter()
                .map(|p| FieldEntry {
                    label: p.label.clone(),
                    value: p.text.clone(),
                })
                .collect(),
            addresses: card.addresses.iter().map(address_entry).collect(),
            birthday: card.birthday,
            website: card.websites.first().cloned().unwrap_or_default(),
            note: card.note.clone(),
        }
    }

    /// The fields as saved: one-line texts trimmed, line breaks of notes and
    /// streets made `\n`, empty rows dropped.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        for text in [
            &mut self.given,
            &mut self.family,
            &mut self.additional,
            &mut self.nickname,
            &mut self.company,
            &mut self.title,
            &mut self.website,
        ] {
            *text = text.trim().to_owned();
        }
        self.note = multiline(&self.note);
        self.emails.retain(|e| !e.value.trim().is_empty());
        self.phones.retain(|p| !p.value.trim().is_empty());
        self.addresses.retain(|a| !a.is_empty());
        for e in self.emails.iter_mut().chain(self.phones.iter_mut()) {
            e.value = e.value.trim().to_owned();
            e.label = clean_label(&e.label);
        }
        for a in &mut self.addresses {
            *a = a.normalized();
        }
        self
    }

    /// The name the contact is shown with when the card has no other: the
    /// given, middle and family names, else the company, else the first
    /// email address.
    pub fn shown_name(&self) -> String {
        auto_name("", self, "")
    }
}

fn address_entry(a: &CardAddress) -> AddressEntry {
    AddressEntry {
        label: a.label.clone(),
        street: a.street.clone(),
        locality: a.locality.clone(),
        region: a.region.clone(),
        code: a.code.clone(),
        country: a.country.clone(),
    }
}

/// A label with `custom` only for [`LabelKind::Custom`].
fn clean_label(label: &Label) -> Label {
    Label {
        kind: label.kind,
        custom: if label.kind == LabelKind::Custom {
            label.custom.clone()
        } else {
            None
        },
    }
}

/// Text of several lines: `\r\n` made `\n`, trimmed.
fn multiline(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_owned()
}

// ---------------------------------------------------------------------------
// The fields of a stored card
// ---------------------------------------------------------------------------

/// A field the editor shows but does not change on this card.
pub const LOCKABLE: &[&str] = &[
    "given",
    "family",
    "additional",
    "nickname",
    "company",
    "title",
    "note",
];

/// What the editor starts from for a stored card: its fields as the server
/// reads them, the fields it must not change, and what else decides a
/// change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorFields {
    /// The fields ([`ContactFields::normalized`]). The note is the stored
    /// note itself (unescaped), unless it is locked: then it is the note as
    /// shown.
    pub fields: ContactFields,
    /// Fields of [`LOCKABLE`] that are not changed here: a note longer than
    /// [`MAX_NOTE_CHARS`] or holding characters the editor does not write,
    /// other texts longer than [`MAX_TEXT_CHARS`] (what is shown of them is
    /// shortened).
    pub locked: Vec<&'static str>,
    /// The `ORG` line has parts the editor does not show (departments):
    /// the company cannot be cleared here without losing them.
    pub org_units: bool,
}

impl EditorFields {
    /// Fields with nothing locked (a card WeMailIt made, tests).
    pub fn plain(fields: ContactFields) -> Self {
        Self {
            fields: fields.normalized(),
            locked: Vec::new(),
            org_units: false,
        }
    }

    fn is_locked(&self, field: &str) -> bool {
        self.locked.contains(&field)
    }
}

/// The components of a structured value (`N`, `ORG`), each with its comma
/// lists joined by a space (as the reader does), not cleaned.
fn parts_of(value: &str) -> Vec<String> {
    split_escaped(value, ';')
        .into_iter()
        .map(|part| {
            split_escaped(part, ',')
                .into_iter()
                .map(unescape)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Whether a one-line text read from a card is longer than the editor
/// shows of it.
fn too_long_to_show(text: &str) -> bool {
    text.trim().chars().count() > MAX_TEXT_CHARS
}

/// The editor's fields of the card in `raw` ([`EditorFields`]).
///
/// # Errors
///
/// [`NotEditable`] when the card cannot be changed safely.
pub fn editor_fields(raw: &[u8]) -> Result<EditorFields, NotEditable> {
    let (card, doc) = open(raw)?;
    let mut fields = ContactFields::of_card(&card).normalized();
    let mut locked: Vec<&'static str> = Vec::new();
    let value_of = |name: &str| -> Option<String> {
        doc.first_read(name)
            .and_then(|i| parse_line(doc.text(i)).map(|p| p.value.to_owned()))
    };
    if let Some(v) = value_of("NOTE") {
        let exact = multiline(&unescape(&v));
        if exact.chars().count() > MAX_NOTE_CHARS || exact.chars().any(|c| refused_char(c, true)) {
            locked.push("note");
        } else {
            fields.note = exact;
        }
    }
    if value_of("TITLE").is_some_and(|v| too_long_to_show(&unescape(&v))) {
        locked.push("title");
    }
    if let Some(v) = value_of("NICKNAME") {
        let first = split_escaped(&v, ',')
            .into_iter()
            .map(unescape)
            .find(|s| !s.trim().is_empty());
        if first.is_some_and(|f| too_long_to_show(&f)) {
            locked.push("nickname");
        }
    }
    let mut org_units = false;
    if let Some(v) = value_of("ORG") {
        let parts: Vec<String> = parts_of(&v).into_iter().filter(|p| !p.is_empty()).collect();
        org_units = parts.len() > 1;
        if parts.first().is_some_and(|p| too_long_to_show(p)) {
            locked.push("company");
        }
    }
    if let Some(v) = value_of("N") {
        let parts = parts_of(&v);
        for (k, field) in [(0, "family"), (1, "given"), (2, "additional")] {
            if parts.get(k).is_some_and(|p| too_long_to_show(p)) {
                locked.push(field);
            }
        }
    }
    Ok(EditorFields {
        fields,
        locked,
        org_units,
    })
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// One thing to fix before saving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldProblem {
    /// Which field: `name`, `given`, `emails.2.value`, `phones.0.label`,
    /// `addresses.1.street`, `birthday`, `website`, `note`, `emails`, `card`,
    /// or `base.<path>` for the fields the change started from.
    pub field: String,
    /// `required`, `email`, `phone`, `day_month`, `days_in_month`, `year`,
    /// `leap_day`, `website`, `too_long`, `too_many`, `control_characters`,
    /// `custom_label`, `card_too_large`, `not_editable` or `company_units`.
    pub code: &'static str,
    /// What to say (the mockup's words).
    pub message: String,
}

pub(super) fn problem(
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
) -> FieldProblem {
    FieldProblem {
        field: field.into(),
        code,
        message: message.into(),
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Whether `c` is refused in a value: a control character (a line break
/// only where several lines are allowed), a character that changes the
/// writing direction, or a Unicode line or paragraph separator (which some
/// readers take as a line break).
pub(super) fn refused_char(c: char, lines: bool) -> bool {
    if c == '\n' {
        return !lines;
    }
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Checks a text field: refused characters and its length.
fn check_text(out: &mut Vec<FieldProblem>, field: String, text: &str, max: usize, lines: bool) {
    if text.chars().any(|c| refused_char(c, lines)) {
        out.push(problem(
            field,
            "control_characters",
            "Remove the control characters (such as tabs or line breaks) from this field.",
        ));
    } else if text.chars().count() > max {
        out.push(problem(
            field,
            "too_long",
            "This is longer than WeMailIt saves.",
        ));
    }
}

fn locked_problem(field: &str) -> FieldProblem {
    problem(
        field,
        "not_editable",
        "This field is longer than WeMailIt changes, so it stays as it is on the card.",
    )
}

/// Whether `label` may be saved on an entry of a list where `allowed` are
/// the fixed labels and `known` the labels the stored card has.
fn label_ok(label: &Label, allowed: &[LabelKind], known: &[&Label]) -> bool {
    if label.kind == LabelKind::Custom {
        // A label of the card's own is kept, never made up.
        return label.custom.as_ref().is_some_and(|text| {
            known
                .iter()
                .any(|k| k.kind == LabelKind::Custom && k.custom.as_ref() == Some(text))
        });
    }
    allowed.contains(&label.kind)
}

const EMAIL_LABELS: &[LabelKind] = &[LabelKind::Work, LabelKind::Home, LabelKind::Other];
const PHONE_LABELS: &[LabelKind] = &[
    LabelKind::Mobile,
    LabelKind::Work,
    LabelKind::Home,
    LabelKind::Fax,
    LabelKind::Other,
];

fn label_problem(field: String) -> FieldProblem {
    problem(
        field,
        "custom_label",
        "This label cannot be saved. Choose one of the labels offered.",
    )
}

/// The checks of saving `fields` (as sent: rows are numbered as sent, empty
/// ones skipped) over the stored card's `stored` fields (`None` for a new
/// contact) in `this_year`. Values the stored card already has pass as
/// they are: only what changed must pass the checks of a value typed.
#[allow(clippy::too_many_lines)] // one check per field, in the editor's order
pub fn check(
    stored: Option<&EditorFields>,
    fields: &ContactFields,
    this_year: u16,
) -> Vec<FieldProblem> {
    let empty = EditorFields::default();
    let stored = stored.unwrap_or(&empty);
    let base = &stored.fields;
    let mut out = Vec::new();
    let has_email = fields.emails.iter().any(|e| !e.value.trim().is_empty());
    if fields.given.trim().is_empty()
        && fields.family.trim().is_empty()
        && fields.company.trim().is_empty()
        && !has_email
    {
        out.push(problem(
            "name",
            "required",
            "Give the contact a name, a company or an email address.",
        ));
    }
    for (field, text, old) in [
        ("given", &fields.given, &base.given),
        ("family", &fields.family, &base.family),
        ("additional", &fields.additional, &base.additional),
        ("nickname", &fields.nickname, &base.nickname),
        ("company", &fields.company, &base.company),
        ("title", &fields.title, &base.title),
    ] {
        let text = text.trim();
        if text == old.as_str() {
            continue;
        }
        if stored.is_locked(field) {
            out.push(locked_problem(field));
            continue;
        }
        check_text(&mut out, field.to_owned(), text, MAX_TEXT_CHARS, false);
    }
    if stored.org_units && !base.company.is_empty() && fields.company.trim().is_empty() {
        out.push(problem(
            "company",
            "company_units",
            "This company has departments on the card that WeMailIt does not show. Change the \
             company instead, or clear it in SOGo.",
        ));
    }
    for (list, name) in [(&fields.emails, "emails"), (&fields.phones, "phones")] {
        let shown = list.iter().filter(|e| !e.value.trim().is_empty()).count();
        if shown > MAX_ENTRIES {
            out.push(problem(
                name,
                "too_many",
                format!("WeMailIt saves at most {MAX_ENTRIES} of these."),
            ));
        }
    }
    let known_emails: Vec<&Label> = base.emails.iter().map(|e| &e.label).collect();
    for (i, e) in fields.emails.iter().enumerate() {
        let value = e.value.trim();
        if value.is_empty() {
            continue;
        }
        if !base.emails.iter().any(|b| b.value == value) {
            let before = out.len();
            check_text(
                &mut out,
                format!("emails.{i}.value"),
                value,
                MAX_EMAIL_CHARS,
                false,
            );
            if out.len() == before && !usable_address(value) {
                out.push(problem(
                    format!("emails.{i}.value"),
                    "email",
                    "Not a complete email address. It should look like name@example.com.",
                ));
            }
        }
        if !label_ok(&e.label, EMAIL_LABELS, &known_emails) {
            out.push(label_problem(format!("emails.{i}.label")));
        }
    }
    let known_phones: Vec<&Label> = base.phones.iter().map(|e| &e.label).collect();
    for (i, p) in fields.phones.iter().enumerate() {
        let value = p.value.trim();
        if value.is_empty() {
            continue;
        }
        if !base.phones.iter().any(|b| b.value == value) {
            let before = out.len();
            check_text(
                &mut out,
                format!("phones.{i}.value"),
                value,
                MAX_PHONE_CHARS,
                false,
            );
            if out.len() == before && dial_form(value).is_none() {
                out.push(problem(
                    format!("phones.{i}.value"),
                    "phone",
                    "Use digits, spaces and + ( ) - . / only, with at least 3 digits.",
                ));
            }
        }
        if !label_ok(&p.label, PHONE_LABELS, &known_phones) {
            out.push(label_problem(format!("phones.{i}.label")));
        }
    }
    if fields.addresses.iter().filter(|a| !a.is_empty()).count() > MAX_ENTRIES {
        out.push(problem(
            "addresses",
            "too_many",
            format!("WeMailIt saves at most {MAX_ENTRIES} of these."),
        ));
    }
    let known_places: Vec<&Label> = base.addresses.iter().map(|a| &a.label).collect();
    for (i, a) in fields.addresses.iter().enumerate() {
        if a.is_empty() {
            continue;
        }
        let place = a.normalized();
        if !base.addresses.iter().any(|b| b.same_place(&place)) {
            check_text(
                &mut out,
                format!("addresses.{i}.street"),
                &place.street,
                MAX_STREET_CHARS,
                true,
            );
            for (part, text) in [
                ("locality", &place.locality),
                ("region", &place.region),
                ("code", &place.code),
                ("country", &place.country),
            ] {
                check_text(
                    &mut out,
                    format!("addresses.{i}.{part}"),
                    text,
                    MAX_TEXT_CHARS,
                    false,
                );
            }
        }
        if !label_ok(&a.label, EMAIL_LABELS, &known_places) {
            out.push(label_problem(format!("addresses.{i}.label")));
        }
    }
    if fields.birthday != base.birthday {
        if let Some(b) = fields.birthday {
            if let Some(p) = birthday_problem(b, this_year) {
                out.push(p);
            }
        }
    }
    let site = fields.website.trim();
    if site != base.website {
        let before = out.len();
        check_text(&mut out, "website".to_owned(), site, MAX_URL_CHARS, false);
        let web = site
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || site
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
        if out.len() == before && !site.is_empty() && (!web || website(site).is_none()) {
            out.push(problem(
                "website",
                "website",
                "Start the address with https:// (or http://), for example https://example.com.",
            ));
        }
    }
    let note = multiline(&fields.note);
    if note != base.note {
        if stored.is_locked("note") {
            out.push(problem(
                "note",
                "not_editable",
                "These notes are longer than WeMailIt changes, so they stay as they are on the \
                 card.",
            ));
        } else {
            check_text(&mut out, "note".to_owned(), &note, MAX_NOTE_CHARS, true);
        }
    }
    out
}

/// The checks of the fields a change says it started from (`base`): only
/// their size, as `base.<path>`. Whether they are the stored card's is
/// decided by the caller.
pub fn check_base(base: &ContactFields) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    let long = |out: &mut Vec<FieldProblem>, field: String, text: &str, max: usize| {
        if text.chars().count() > max {
            out.push(problem(
                field,
                "too_long",
                "This is longer than WeMailIt saves.",
            ));
        }
    };
    for (field, text) in [
        ("given", &base.given),
        ("family", &base.family),
        ("additional", &base.additional),
        ("nickname", &base.nickname),
        ("company", &base.company),
        ("title", &base.title),
    ] {
        long(&mut out, format!("base.{field}"), text, MAX_TEXT_CHARS);
    }
    long(
        &mut out,
        "base.website".to_owned(),
        &base.website,
        MAX_URL_CHARS,
    );
    long(&mut out, "base.note".to_owned(), &base.note, MAX_NOTE_CHARS);
    for (name, count) in [
        ("emails", base.emails.len()),
        ("phones", base.phones.len()),
        ("addresses", base.addresses.len()),
    ] {
        if count > MAX_ENTRIES {
            out.push(problem(
                format!("base.{name}"),
                "too_many",
                format!("WeMailIt saves at most {MAX_ENTRIES} of these."),
            ));
        }
    }
    let label_long = |out: &mut Vec<FieldProblem>, field: String, label: &Label| {
        if label
            .custom
            .as_ref()
            .is_some_and(|c| c.chars().count() > MAX_LABEL_CHARS)
        {
            out.push(problem(
                field,
                "too_long",
                "This is longer than WeMailIt saves.",
            ));
        }
    };
    for (i, e) in base.emails.iter().enumerate().take(MAX_ENTRIES + 1) {
        long(
            &mut out,
            format!("base.emails.{i}.value"),
            &e.value,
            MAX_EMAIL_CHARS,
        );
        label_long(&mut out, format!("base.emails.{i}.label"), &e.label);
    }
    for (i, p) in base.phones.iter().enumerate().take(MAX_ENTRIES + 1) {
        long(
            &mut out,
            format!("base.phones.{i}.value"),
            &p.value,
            MAX_PHONE_CHARS,
        );
        label_long(&mut out, format!("base.phones.{i}.label"), &p.label);
    }
    for (i, a) in base.addresses.iter().enumerate().take(MAX_ENTRIES + 1) {
        long(
            &mut out,
            format!("base.addresses.{i}.street"),
            &a.street,
            MAX_READ_STREET_CHARS,
        );
        for (part, text) in [
            ("locality", &a.locality),
            ("region", &a.region),
            ("code", &a.code),
            ("country", &a.country),
        ] {
            long(
                &mut out,
                format!("base.addresses.{i}.{part}"),
                text,
                MAX_TEXT_CHARS,
            );
        }
        label_long(&mut out, format!("base.addresses.{i}.label"), &a.label);
    }
    out
}

/// The problem of a birthday, in the mockup's words.
fn birthday_problem(b: Birthday, this_year: u16) -> Option<FieldProblem> {
    if !(1..=12).contains(&b.month) || b.day == 0 {
        return Some(problem(
            "birthday",
            "day_month",
            "Choose both the day and the month, or neither.",
        ));
    }
    let month_name = MONTHS
        .get(usize::from(b.month).saturating_sub(1))
        .copied()
        .unwrap_or("");
    let max = days_in(b.month, None);
    if b.day > max {
        return Some(problem(
            "birthday",
            "days_in_month",
            format!("{month_name} has only {max} days."),
        ));
    }
    if let Some(year) = b.year {
        if !(FIRST_YEAR..=this_year).contains(&year) {
            return Some(problem(
                "birthday",
                "year",
                format!(
                    "Enter the year as four digits, {FIRST_YEAR} to {this_year}, or leave it empty."
                ),
            ));
        }
        if b.day > days_in(b.month, Some(year)) {
            return Some(problem(
                "birthday",
                "leap_day",
                format!("{year} has no 29 February."),
            ));
        }
    }
    None
}

/// The problem of a card that would be larger than WeMailIt writes.
pub fn too_large() -> FieldProblem {
    problem(
        "card",
        "card_too_large",
        "This contact is larger than WeMailIt saves. Shorten the notes or remove a field.",
    )
}

// ---------------------------------------------------------------------------
// Merging a change onto a newer version
// ---------------------------------------------------------------------------

/// The change from `base` to `mine` applied onto `newer` (all normalized
/// here), the way [`apply`] writes it: a one-of field is `mine` when it was
/// changed, else `newer`'s; list entries changed or removed are matched by
/// value in `newer` (a changed one not found there is added, a removed one
/// not found is left out), added ones are added (once).
pub fn merge(base: &ContactFields, mine: &ContactFields, newer: &ContactFields) -> ContactFields {
    let base = base.clone().normalized();
    let mine = mine.clone().normalized();
    let newer = newer.clone().normalized();
    let pick = |b: &String, m: &String, n: &String| if m == b { n.clone() } else { m.clone() };
    let same_entry = |a: &FieldEntry, b: &FieldEntry| a.value == b.value;
    ContactFields {
        given: pick(&base.given, &mine.given, &newer.given),
        family: pick(&base.family, &mine.family, &newer.family),
        additional: pick(&base.additional, &mine.additional, &newer.additional),
        nickname: pick(&base.nickname, &mine.nickname, &newer.nickname),
        company: pick(&base.company, &mine.company, &newer.company),
        title: pick(&base.title, &mine.title, &newer.title),
        emails: merge_list(&base.emails, &mine.emails, &newer.emails, same_entry),
        phones: merge_list(&base.phones, &mine.phones, &newer.phones, same_entry),
        addresses: merge_list(
            &base.addresses,
            &mine.addresses,
            &newer.addresses,
            AddressEntry::same_place,
        ),
        birthday: if mine.birthday == base.birthday {
            newer.birthday
        } else {
            mine.birthday
        },
        website: pick(&base.website, &mine.website, &newer.website),
        note: pick(&base.note, &mine.note, &newer.note),
    }
}

fn merge_list<E: PartialEq + Clone>(
    base: &[E],
    mine: &[E],
    newer: &[E],
    same_value: impl Fn(&E, &E) -> bool,
) -> Vec<E> {
    let mut out: Vec<E> = newer.to_vec();
    // Entries of `out` already decided by a change (never matched again).
    let mut taken: Vec<bool> = vec![false; out.len()];
    let find = |out: &[E], taken: &[bool], e: &E| {
        (0..out.len()).find(|k| !taken.get(*k).copied().unwrap_or(true) && out.get(*k) == Some(e))
    };
    for change in diff(base, mine, same_value) {
        match change {
            Change::Modify(old, new) => {
                if let Some(k) = find(&out, &taken, old) {
                    if let (Some(slot), Some(t)) = (out.get_mut(k), taken.get_mut(k)) {
                        *slot = new.clone();
                        *t = true;
                    }
                } else {
                    out.push(new.clone());
                    taken.push(true);
                }
            }
            Change::Remove(old) => {
                if let Some(k) = find(&out, &taken, old) {
                    out.remove(k);
                    taken.remove(k);
                }
            }
            Change::Add(new) => {
                if let Some(k) = find(&out, &taken, new) {
                    if let Some(t) = taken.get_mut(k) {
                        *t = true;
                    }
                } else {
                    out.push(new.clone());
                    taken.push(true);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Whether a card can be changed
// ---------------------------------------------------------------------------

/// Why WeMailIt does not change a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotEditable {
    /// Its address book is read-only for the account.
    ReadOnlyBook,
    /// The card cannot be read.
    Unreadable,
    /// vCard 2.1, or no version WeMailIt knows.
    OldVersion,
    /// A field WeMailIt shows is in an encoding it does not decode.
    Undecodable,
    /// No version (`ETag`) is known to change it against.
    NoVersion,
    /// More lines than WeMailIt changes safely ([`MAX_EDIT_LINES`],
    /// [`MAX_EDIT_PROPERTY_LINES`]), or the change took too much work.
    TooLarge,
    /// Saved on the server but not kept here (storage limits): there is no
    /// stored version to change until the next sync.
    NotKept,
    /// A list (`KIND:group`): the contact editor does not change it (Edit
    /// List does, [`super::lists`]).
    List,
}

impl NotEditable {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            NotEditable::ReadOnlyBook => "read_only_book",
            NotEditable::Unreadable => "unreadable",
            NotEditable::OldVersion => "old_version",
            NotEditable::Undecodable => "undecodable",
            NotEditable::NoVersion => "no_version",
            NotEditable::TooLarge => "too_large",
            NotEditable::NotKept => "not_kept",
            NotEditable::List => "list",
        }
    }

    /// What to say (engine text).
    pub fn reason(self) -> &'static str {
        match self {
            NotEditable::ReadOnlyBook => {
                "This address book is read-only for this account. Nothing was changed"
            }
            NotEditable::Unreadable => {
                "WeMailIt cannot read this card safely, so it does not change it. Nothing was changed"
            }
            NotEditable::OldVersion => {
                "This card is in an old vCard version that WeMailIt does not change. Nothing was \
                 changed"
            }
            NotEditable::Undecodable => {
                "This card has fields in an encoding WeMailIt does not change. Nothing was changed"
            }
            NotEditable::NoVersion => {
                "The version of this card on the server is not known yet. Sync contacts and try \
                 again. Nothing was changed"
            }
            NotEditable::TooLarge => {
                "This card has more lines than WeMailIt changes safely. Nothing was changed"
            }
            NotEditable::NotKept => {
                "This contact shows here after the next sync; change it then. Nothing was changed"
            }
            NotEditable::List => {
                "This is a list: change it with Edit List. Nothing was changed"
            }
        }
    }
}

/// The properties the editor changes.
const OWNED: &[&str] = &[
    "FN", "N", "NICKNAME", "ORG", "TITLE", "EMAIL", "TEL", "ADR", "BDAY", "URL", "NOTE",
];

/// The card in `raw` read and split into lines, if it can be changed line
/// by line (its book and version are the caller's to check).
fn open(raw: &[u8]) -> Result<(Box<Card>, Doc<'_>), NotEditable> {
    let card = match read_card(raw, false) {
        ReadCard::Unreadable(_) => return Err(NotEditable::Unreadable),
        ReadCard::Card(card) => card,
    };
    if !matches!(card.version, CardVersion::V3 | CardVersion::V4) {
        return Err(NotEditable::OldVersion);
    }
    let doc = Doc::parse(raw).ok_or(NotEditable::Unreadable)?;
    if doc.end.saturating_sub(doc.begin + 1) > MAX_EDIT_LINES {
        return Err(NotEditable::TooLarge);
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut large = false;
    for line in doc.content() {
        let Some(&owned) = OWNED.iter().find(|o| **o == line.name) else {
            continue;
        };
        if parse_line(&line.text).is_some_and(|p| p.undecodable()) {
            return Err(NotEditable::Undecodable);
        }
        let n = counts.entry(owned).or_insert(0);
        *n += 1;
        large |= *n > MAX_EDIT_PROPERTY_LINES;
    }
    if large {
        return Err(NotEditable::TooLarge);
    }
    Ok((card, doc))
}

/// Whether the card in `raw` can be changed line by line (its book and
/// version are the caller's to check).
///
/// # Errors
///
/// Why not.
pub fn editable(raw: &[u8]) -> Result<(), NotEditable> {
    open(raw).map(|_| ())
}

// ---------------------------------------------------------------------------
// The card text, line by line
// ---------------------------------------------------------------------------

/// What happens to a line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Edit {
    /// Copied byte for byte.
    Keep,
    /// Written as this (unfolded) line.
    Replace(String),
    /// Left out.
    Remove,
}

/// One logical line of the card.
#[derive(Debug, Clone)]
struct DocLine {
    /// Its bytes in the card, folds and line end included.
    start: usize,
    end: usize,
    /// Unfolded, without the line end.
    text: String,
    /// Its property name (upper case; empty when the line does not parse).
    name: String,
    /// Its group (upper case).
    group: Option<String>,
    edit: Edit,
    /// Lines written before it.
    before: Vec<String>,
    /// Lines written after it.
    after: Vec<String>,
}

/// A card's text as lines.
#[derive(Debug, Clone)]
struct Doc<'a> {
    raw: &'a [u8],
    lines: Vec<DocLine>,
    /// The line end of new lines: the card's own.
    eol: &'static str,
    /// The `BEGIN:VCARD` and `END:VCARD` lines.
    begin: usize,
    end: usize,
    version: CardVersion,
    /// Units of work done (lines walked, lines read).
    work: Cell<u64>,
}

impl<'a> Doc<'a> {
    /// Splits `raw` into logical lines; `None` when it is not one card with
    /// UTF-8 lines.
    fn parse(raw: &'a [u8]) -> Option<Self> {
        let mut lines: Vec<DocLine> = Vec::new();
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
                    lines.push(DocLine {
                        start: at,
                        end: at + len,
                        text: String::new(),
                        name: String::new(),
                        group: None,
                        edit: Edit::Keep,
                        before: Vec::new(),
                        after: Vec::new(),
                    });
                    texts.push(content.to_vec());
                }
            }
            at += len;
        }
        for (line, text) in lines.iter_mut().zip(texts) {
            line.text = String::from_utf8(text).ok()?;
            if let Some(p) = parse_line(&line.text) {
                line.name = p.name;
                line.group = p.group;
            }
        }
        // A byte-order mark before `BEGIN` stays where it is.
        let is = |l: &DocLine, what: &str| {
            l.text
                .trim_start_matches('\u{FEFF}')
                .trim()
                .eq_ignore_ascii_case(what)
        };
        let begin = lines.iter().position(|l| !l.text.trim().is_empty())?;
        if !is(lines.get(begin)?, "BEGIN:VCARD") {
            return None;
        }
        let end = begin
            + 1
            + lines
                .get(begin + 1..)?
                .iter()
                .position(|l| is(l, "END:VCARD"))?;
        let eol = if raw.windows(2).any(|w| w == b"\r\n") || !raw.contains(&b'\n') {
            "\r\n"
        } else {
            "\n"
        };
        let version = lines
            .get(begin + 1..end)?
            .iter()
            .filter(|l| l.name == "VERSION")
            .find_map(|l| parse_line(&l.text))
            .map_or(CardVersion::Other, |l| match l.value.trim() {
                "2.1" => CardVersion::V21,
                "3.0" => CardVersion::V3,
                "4.0" => CardVersion::V4,
                _ => CardVersion::Other,
            });
        Some(Self {
            raw,
            lines,
            eol,
            begin,
            end,
            version,
            work: Cell::new(0),
        })
    }

    fn spend(&self, units: u64) {
        self.work.set(self.work.get().saturating_add(units));
    }

    /// The content lines (between `BEGIN` and `END`).
    fn content(&self) -> impl Iterator<Item = &DocLine> {
        self.lines
            .get(self.begin + 1..self.end)
            .unwrap_or_default()
            .iter()
    }

    /// Indexes of the content lines named `name` (upper case), in order,
    /// not removed.
    fn named(&self, name: &str) -> Vec<usize> {
        self.spend(u64::try_from(self.end.saturating_sub(self.begin)).unwrap_or(u64::MAX));
        (self.begin + 1..self.end)
            .filter(|i| {
                self.lines
                    .get(*i)
                    .is_some_and(|l| l.edit != Edit::Remove && l.name == name)
            })
            .collect()
    }

    /// The first line named `name` that the reader reads (decodable).
    fn first_read(&self, name: &str) -> Option<usize> {
        self.named(name).into_iter().find(|i| {
            self.lines
                .get(*i)
                .and_then(|l| parse_line(&l.text))
                .is_some_and(|p| !p.undecodable())
        })
    }

    fn text(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", |l| l.text.as_str())
    }

    fn group(&self, i: usize) -> Option<&str> {
        self.lines.get(i).and_then(|l| l.group.as_deref())
    }

    /// The value of line `i` as written (escaped).
    fn raw_value(&self, i: usize) -> String {
        parse_line(self.text(i)).map_or_else(String::new, |p| p.value.to_owned())
    }

    fn set(&mut self, i: usize, edit: Edit) {
        if let Some(l) = self.lines.get_mut(i) {
            l.edit = edit;
        }
    }

    fn insert_before(&mut self, i: usize, text: String) {
        if let Some(l) = self.lines.get_mut(i) {
            l.before.push(text);
        }
    }

    fn insert_after(&mut self, i: usize, text: String) {
        if let Some(l) = self.lines.get_mut(i) {
            l.after.push(text);
        }
    }

    /// Adds a line after the last line named `name`, else before `END`.
    fn add_after_last(&mut self, name: &str, text: String) {
        match self.named(name).last() {
            Some(&i) => self.insert_after(i, text),
            None => self.insert_before(self.end, text),
        }
    }

    /// The text of line `i` with its value replaced by `value` (escaped
    /// already), its name and parameters kept as written.
    fn with_value(&self, i: usize, value: &str) -> String {
        let text = self.text(i);
        match head_end(text) {
            Some(colon) => format!("{}:{value}", text.get(..colon).unwrap_or("")),
            None => text.to_owned(),
        }
    }

    /// The card written: kept lines byte for byte, new and changed lines
    /// folded.
    fn render(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(self.raw.len() + 256);
        let push_written = |out: &mut Vec<u8>, text: &str| {
            // A kept last line without a line end before a written one.
            if out.last().is_some_and(|b| *b != b'\n') {
                out.extend_from_slice(self.eol.as_bytes());
            }
            out.extend_from_slice(fold(text, self.eol).as_bytes());
        };
        for line in &self.lines {
            for text in &line.before {
                push_written(&mut out, text);
            }
            match &line.edit {
                Edit::Keep => {
                    if out.last().is_some_and(|b| *b != b'\n') {
                        out.extend_from_slice(self.eol.as_bytes());
                    }
                    out.extend_from_slice(self.raw.get(line.start..line.end).unwrap_or_default());
                }
                Edit::Replace(text) => push_written(&mut out, text),
                Edit::Remove => {}
            }
            for text in &line.after {
                push_written(&mut out, text);
            }
        }
        out
    }
}

/// Where the name and parameters of a line end (its first colon outside
/// double quotes).
pub(super) fn head_end(text: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ':' && !quoted {
            return Some(i);
        }
    }
    None
}

/// Whether `c` must never stand in a written line: a control character or a
/// Unicode line or paragraph separator.
fn breaks_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// `line` (no line end) folded at [`FOLD_OCTETS`] octets on character
/// boundaries, each part ended with `eol`; every control or line-separator
/// character left (none passes the checks) is made a space, so a value can
/// never start a line of its own.
pub(super) fn fold(line: &str, eol: &str) -> String {
    let safe: String = line
        .chars()
        .map(|c| if breaks_line(c) { ' ' } else { c })
        .collect();
    let mut out = String::with_capacity(safe.len() + safe.len() / 70 * 3 + 2);
    let mut used = 0usize;
    for c in safe.chars() {
        let n = c.len_utf8();
        if used + n > FOLD_OCTETS {
            out.push_str(eol);
            out.push(' ');
            used = 1;
        }
        out.push(c);
        used += n;
    }
    out.push_str(eol);
    out
}

/// A text value escaped (RFC 6350 3.4): `\`, `,`, `;` and line breaks
/// (U+2028 and U+2029 too).
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' | '\u{2028}' | '\u{2029}' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Reading one line as the reader does
// ---------------------------------------------------------------------------

/// The `X-ABLabel` lines of each group (the first per group), as the reader
/// takes them.
fn label_lines(doc: &Doc<'_>) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for i in doc.begin + 1..doc.end {
        if let Some(line) = doc.lines.get(i) {
            if line.name == "X-ABLABEL" {
                if let Some(g) = &line.group {
                    out.entry(g.clone()).or_insert(i);
                }
            }
        }
    }
    doc.spend(u64::try_from(doc.end.saturating_sub(doc.begin)).unwrap_or(u64::MAX));
    out
}

/// The card the reader reads from line `i` alone (with the card's version
/// and its group's label).
fn read_one(doc: &Doc<'_>, labels: &HashMap<String, usize>, i: usize) -> Option<Card> {
    let text = doc.text(i);
    doc.spend(1 + u64::try_from(text.len() / 1024).unwrap_or(u64::MAX));
    let mut mini = String::from("BEGIN:VCARD\r\n");
    mini.push_str(match doc.version {
        CardVersion::V4 => "VERSION:4.0\r\n",
        _ => "VERSION:3.0\r\n",
    });
    if let Some(&l) = doc.group(i).and_then(|g| labels.get(g)) {
        mini.push_str(doc.text(l));
        mini.push_str("\r\n");
    }
    mini.push_str(text);
    mini.push_str("\r\nEND:VCARD\r\n");
    match read_card(mini.as_bytes(), false) {
        ReadCard::Card(card) => Some(*card),
        ReadCard::Unreadable(_) => None,
    }
}

/// What a line of a repeating field reads as.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Email(FieldEntry),
    Phone(FieldEntry),
    Address(AddressEntry),
}

fn read_entry(
    doc: &Doc<'_>,
    labels: &HashMap<String, usize>,
    i: usize,
    name: &str,
) -> Option<Entry> {
    let card = read_one(doc, labels, i)?;
    match name {
        "EMAIL" => card.emails.first().map(|e| {
            Entry::Email(FieldEntry {
                label: clean_label(&e.label),
                value: e.address.clone(),
            })
        }),
        "TEL" => card.phones.first().map(|p| {
            Entry::Phone(FieldEntry {
                label: clean_label(&p.label),
                value: p.text.clone(),
            })
        }),
        "ADR" => card.addresses.first().map(|a| {
            let mut e = address_entry(a);
            e.label = clean_label(&e.label);
            Entry::Address(e)
        }),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The change
// ---------------------------------------------------------------------------

/// One change of a repeating field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change<'a, E> {
    /// `0` became `1` (its value, its label or both).
    Modify(&'a E, &'a E),
    Remove(&'a E),
    Add(&'a E),
}

/// The changes from `base` to `new`: equal entries are unchanged; an entry
/// whose value stayed with another label is a label change; the rest are
/// paired in order as edits, then removed or added.
fn diff<'a, E: PartialEq>(
    base: &'a [E],
    new: &'a [E],
    same_value: impl Fn(&E, &E) -> bool,
) -> Vec<Change<'a, E>> {
    let mut used_base = vec![false; base.len()];
    let mut used_new = vec![false; new.len()];
    for (n, entry) in new.iter().enumerate() {
        if let Some(b) = (0..base.len()).find(|b| !used_base[*b] && base[*b] == *entry) {
            used_base[b] = true;
            used_new[n] = true;
        }
    }
    let mut out = Vec::new();
    for (n, entry) in new.iter().enumerate() {
        if used_new[n] {
            continue;
        }
        if let Some(b) = (0..base.len()).find(|b| !used_base[*b] && same_value(&base[*b], entry)) {
            used_base[b] = true;
            used_new[n] = true;
            out.push(Change::Modify(&base[b], entry));
        }
    }
    let mut left_base = (0..base.len()).filter(|b| !used_base[*b]);
    for (n, entry) in new.iter().enumerate() {
        if used_new[n] {
            continue;
        }
        match left_base.next() {
            Some(b) => out.push(Change::Modify(&base[b], entry)),
            None => out.push(Change::Add(entry)),
        }
    }
    for b in left_base {
        out.push(Change::Remove(&base[b]));
    }
    out
}

/// The `TYPE` values that are labels (removed when the label changes).
fn label_type(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "work" | "home" | "cell" | "mobile" | "iphone" | "fax" | "other"
    )
}

/// The `TYPE` value written for a fixed label (`None`: no type, "other").
fn type_of(kind: LabelKind, v4: bool) -> Option<&'static str> {
    let upper = match kind {
        LabelKind::Work => "WORK",
        LabelKind::Home => "HOME",
        LabelKind::Mobile => "CELL",
        LabelKind::Fax => "FAX",
        LabelKind::Other | LabelKind::Custom => return None,
    };
    Some(if v4 {
        match upper {
            "WORK" => "work",
            "HOME" => "home",
            "CELL" => "cell",
            _ => "fax",
        }
    } else {
        upper
    })
}

/// A line's head (name and parameters) with the label changed to `kind`:
/// label `TYPE`s removed (other types kept, quoted as they were), the new
/// one added, the group dropped (`drop_group`); with `plain_value`, a
/// `VALUE` parameter dropped too (a number written as text).
fn relabel(
    head: &str,
    kind: Option<LabelKind>,
    v4: bool,
    drop_group: bool,
    plain_value: bool,
) -> String {
    let pieces = split_unquoted(head, ';');
    let mut out = String::new();
    let first = pieces.first().copied().unwrap_or("");
    let name = if drop_group {
        first.rsplit_once('.').map_or(first, |(_, n)| n)
    } else {
        first
    };
    out.push_str(name);
    for piece in pieces.iter().skip(1) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        match piece.split_once('=') {
            Some((pname, values))
                if pname.trim().eq_ignore_ascii_case("TYPE") && kind.is_some() =>
            {
                let values = values.trim();
                let unquoted = values.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
                let quoted = unquoted.is_some();
                let kept: Vec<&str> = unquoted
                    .unwrap_or(values)
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty() && !label_type(v))
                    .collect();
                if !kept.is_empty() {
                    let joined = kept.join(",");
                    if quoted || joined.contains([':', ';']) {
                        out.push_str(";TYPE=\"");
                        out.push_str(&joined);
                        out.push('"');
                    } else {
                        out.push_str(";TYPE=");
                        out.push_str(&joined);
                    }
                }
            }
            Some((pname, _)) if plain_value && pname.trim().eq_ignore_ascii_case("VALUE") => {}
            None if kind.is_some() && label_type(piece) => {}
            _ => {
                out.push(';');
                out.push_str(piece);
            }
        }
    }
    if let Some(t) = kind.and_then(|k| type_of(k, v4)) {
        out.push_str(";TYPE=");
        out.push_str(t);
    }
    out
}

/// The group of a head as written (`item1` of `item1.TEL;…`).
fn written_group(head: &str) -> Option<&str> {
    let first = split_unquoted(head, ';').first().copied().unwrap_or("");
    first.rsplit_once('.').map(|(g, _)| g.trim())
}

/// What a set of changes to the card's lines keeps track of.
struct Editor<'a> {
    doc: Doc<'a>,
    labels: HashMap<String, usize>,
    /// Groups whose label line may be left without a property.
    touched_groups: HashSet<String>,
    /// Every group name on the card and made here (upper case).
    groups: HashSet<String>,
    /// Lines already matched to a change of this save (never matched
    /// again).
    used: HashSet<usize>,
    v4: bool,
    deadline: Instant,
}

impl<'a> Editor<'a> {
    fn new(doc: Doc<'a>) -> Self {
        let labels = label_lines(&doc);
        let v4 = doc.version == CardVersion::V4;
        let groups = doc.lines.iter().filter_map(|l| l.group.clone()).collect();
        Self {
            doc,
            labels,
            touched_groups: HashSet::new(),
            groups,
            used: HashSet::new(),
            v4,
            deadline: Instant::now() + MAX_EDIT_TIME,
        }
    }

    /// Whether the change has taken more work or time than allowed.
    fn over(&self) -> bool {
        self.doc.work.get() > MAX_EDIT_WORK || Instant::now() > self.deadline
    }

    /// The lines of property `name` with what each reads as (each line read
    /// once).
    fn entries(&self, name: &str) -> Vec<(usize, Entry)> {
        self.doc
            .named(name)
            .into_iter()
            .filter_map(|i| read_entry(&self.doc, &self.labels, i, name).map(|e| (i, e)))
            .collect()
    }

    /// Removes line `i`, noting its group.
    fn remove(&mut self, i: usize) {
        if let Some(g) = self.doc.group(i) {
            self.touched_groups.insert(g.to_owned());
        }
        self.doc.set(i, Edit::Remove);
    }

    /// A group name not on the card yet.
    fn fresh_group(&mut self) -> String {
        let mut n = 1usize;
        loop {
            let g = format!("item{n}");
            if self.groups.insert(g.to_ascii_uppercase()) {
                return g;
            }
            n += 1;
        }
    }

    /// The line labelling group `g` with the custom `text`.
    fn label_line(g: &str, text: &str) -> String {
        format!("{g}.X-ABLabel:{}", escape(text))
    }

    /// Line `i` with value `value` (escaped, or the line's own), relabelled
    /// when `new` differs from `old`.
    fn rewrite(&mut self, i: usize, old: &Label, new: &Label, value: &str, plain_value: bool) {
        let text = self.doc.text(i).to_owned();
        let Some(colon) = head_end(&text) else {
            return;
        };
        let head = text.get(..colon).unwrap_or("");
        if old == new {
            let head = if plain_value {
                relabel(head, None, self.v4, false, true)
            } else {
                head.to_owned()
            };
            self.doc.set(i, Edit::Replace(format!("{head}:{value}")));
            return;
        }
        let group = self.doc.group(i).map(str::to_owned);
        let labelled_by_group = group.as_ref().is_some_and(|g| self.labels.contains_key(g));
        if labelled_by_group {
            if let Some(g) = &group {
                self.touched_groups.insert(g.clone());
            }
        }
        if let (LabelKind::Custom, Some(custom)) = (new.kind, new.custom.as_deref()) {
            // A label of the card's own: Apple's group label. A group
            // with no label of its own is kept; else a new one.
            let keep = group.is_some() && !labelled_by_group;
            let head = relabel(head, Some(LabelKind::Custom), self.v4, !keep, plain_value);
            let g = match (keep, written_group(text.get(..colon).unwrap_or(""))) {
                (true, Some(g)) => g.to_owned(),
                _ => self.fresh_group(),
            };
            let line = if keep {
                format!("{head}:{value}")
            } else {
                format!("{g}.{head}:{value}")
            };
            self.doc.set(i, Edit::Replace(line));
            self.doc.insert_after(i, Self::label_line(&g, custom));
        } else {
            let head = relabel(
                head,
                Some(new.kind),
                self.v4,
                labelled_by_group,
                plain_value,
            );
            self.doc.set(i, Edit::Replace(format!("{head}:{value}")));
        }
    }

    /// Adds a line of property `name` with label `label` and `value`
    /// (escaped) after the last line of that property.
    fn add_line(&mut self, name: &str, label: &Label, value: &str) {
        if let (LabelKind::Custom, Some(custom)) = (label.kind, label.custom.as_deref()) {
            let g = self.fresh_group();
            self.doc.add_after_last(name, format!("{g}.{name}:{value}"));
            self.doc.add_after_last(name, Self::label_line(&g, custom));
        } else {
            let line = match type_of(label.kind, self.v4) {
                Some(t) => format!("{name};TYPE={t}:{value}"),
                None => format!("{name}:{value}"),
            };
            self.doc.add_after_last(name, line);
        }
    }

    /// The first line of `lines` not matched yet that reads as `old`.
    fn unused(&self, lines: &[(usize, Entry)], old: &Entry) -> Option<usize> {
        lines
            .iter()
            .find(|(i, e)| !self.used.contains(i) && e == old)
            .map(|(i, _)| *i)
    }

    /// Removes the other lines of the email address `old` (the reader shows
    /// an address once: its other lines go with it).
    fn remove_hidden(&mut self, lines: &[(usize, Entry)], old: &Entry) {
        for (j, e) in lines {
            if !self.used.contains(j) && same_email(e, old) {
                self.used.insert(*j);
                self.remove(*j);
            }
        }
    }

    /// Applies the changes of one repeating field: each line is matched to
    /// at most one change, and a removal removes one line.
    fn repeating(&mut self, name: &str, changes: &[Change<'_, Entry>]) {
        if changes.is_empty() {
            return;
        }
        let lines = self.entries(name);
        let email = name == "EMAIL";
        for change in changes {
            if self.over() {
                return;
            }
            match change {
                Change::Modify(old, new) => match self.unused(&lines, old) {
                    Some(i) => {
                        self.used.insert(i);
                        self.write_entry(i, old, new);
                        if email {
                            self.remove_hidden(&lines, old);
                        }
                    }
                    None => self.add_entry(name, new),
                },
                Change::Remove(old) => {
                    if let Some(i) = self.unused(&lines, old) {
                        self.used.insert(i);
                        self.remove(i);
                    }
                    if email {
                        self.remove_hidden(&lines, old);
                    }
                }
                Change::Add(new) => self.add_entry(name, new),
            }
        }
    }

    fn write_entry(&mut self, i: usize, old: &Entry, new: &Entry) {
        let own = self.doc.raw_value(i);
        match (old, new) {
            (Entry::Email(o), Entry::Email(n)) => {
                // Only the label changed: the value stays as written.
                let value = if o.value == n.value {
                    own
                } else {
                    escape(&n.value)
                };
                self.rewrite(i, &o.label, &n.label, &value, false);
            }
            (Entry::Phone(o), Entry::Phone(n)) => {
                if o.value == n.value {
                    self.rewrite(i, &o.label, &n.label, &own, false);
                } else {
                    let uri = parse_line(self.doc.text(i)).is_some_and(|p| {
                        p.param("VALUE").iter().any(|v| v == "uri")
                            || p.value
                                .trim()
                                .get(..4)
                                .is_some_and(|s| s.eq_ignore_ascii_case("tel:"))
                    });
                    self.rewrite(i, &o.label, &n.label, &escape(&n.value), uri);
                }
            }
            (Entry::Address(o), Entry::Address(n)) => {
                let value = if o.same_place(n) {
                    own
                } else {
                    self.address_value(i, o, n)
                };
                self.rewrite(i, &o.label, &n.label, &value, false);
            }
            _ => {}
        }
    }

    /// The value of `ADR` line `i` with the changed parts written: the
    /// street as the street part (post office box and extended address
    /// emptied, they were shown in it), the others in place; parts not
    /// changed kept as written.
    fn address_value(&self, i: usize, old: &AddressEntry, new: &AddressEntry) -> String {
        let raw = self.doc.raw_value(i);
        let mut parts: Vec<String> = split_escaped(&raw, ';')
            .into_iter()
            .map(str::to_owned)
            .collect();
        while parts.len() < 7 {
            parts.push(String::new());
        }
        if old.street != new.street {
            parts[0] = String::new();
            parts[1] = String::new();
            parts[2] = escape(&new.street);
        }
        for (k, o, n) in [
            (3, &old.locality, &new.locality),
            (4, &old.region, &new.region),
            (5, &old.code, &new.code),
            (6, &old.country, &new.country),
        ] {
            if o != n {
                parts[k] = escape(n);
            }
        }
        parts.join(";")
    }

    fn add_entry(&mut self, name: &str, new: &Entry) {
        match new {
            Entry::Email(n) | Entry::Phone(n) => self.add_line(name, &n.label, &escape(&n.value)),
            Entry::Address(n) => self.add_line(
                name,
                &n.label,
                &format!(
                    ";;{};{};{};{};{}",
                    escape(&n.street),
                    escape(&n.locality),
                    escape(&n.region),
                    escape(&n.code),
                    escape(&n.country)
                ),
            ),
        }
    }

    /// One-of field `name`: line replaced with `value`, added, or removed
    /// (`None`).
    fn scalar(&mut self, name: &str, value: Option<String>) {
        match (self.doc.first_read(name), value) {
            (Some(i), Some(v)) => {
                let text = self.doc.with_value(i, &v);
                self.doc.set(i, Edit::Replace(text));
            }
            (Some(i), None) => self.remove(i),
            (None, Some(v)) => {
                let end = self.doc.end;
                self.doc.insert_before(end, format!("{name}:{v}"));
            }
            (None, None) => {}
        }
    }

    /// Group label lines (`X-AB…`) left without the property they label,
    /// in one walk over the lines for every group touched.
    fn drop_orphan_labels(&mut self) {
        if self.touched_groups.is_empty() {
            return;
        }
        // Per group: its label lines, and whether a property still uses it.
        let mut state: HashMap<String, (Vec<usize>, bool)> = self
            .touched_groups
            .iter()
            .map(|g| (g.clone(), (Vec::new(), false)))
            .collect();
        self.doc
            .spend(u64::try_from(self.doc.end.saturating_sub(self.doc.begin)).unwrap_or(u64::MAX));
        for i in self.doc.begin + 1..self.doc.end {
            let Some(line) = self.doc.lines.get(i) else {
                continue;
            };
            let Some(g) = line.group.as_deref() else {
                continue;
            };
            let Some((labels, used)) = state.get_mut(g) else {
                continue;
            };
            let removed = line.edit == Edit::Remove;
            let moved_away = matches!(
                &line.edit,
                Edit::Replace(t) if parse_line(t).is_none_or(|q| q.group.as_deref() != Some(g))
            );
            if line.name.starts_with("X-AB") {
                if !removed {
                    labels.push(i);
                }
            } else if !removed && !moved_away {
                *used = true;
            }
        }
        for (labels, used) in state.into_values() {
            if !used {
                for i in labels {
                    self.doc.set(i, Edit::Remove);
                }
            }
        }
    }
}

fn same_email(a: &Entry, b: &Entry) -> bool {
    matches!((a, b), (Entry::Email(x), Entry::Email(y)) if x.value.eq_ignore_ascii_case(&y.value))
}

/// The name a card is shown with when it is not given (`FN`): prefix,
/// given, middle and family names and suffix, else the company, else the
/// first email address.
fn auto_name(prefix: &str, f: &ContactFields, suffix: &str) -> String {
    let names = [f.given.as_str(), f.additional.as_str(), f.family.as_str()];
    if names.iter().any(|n| !n.trim().is_empty()) {
        return [prefix, names[0], names[1], names[2], suffix]
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    if !f.company.trim().is_empty() {
        return f.company.trim().to_owned();
    }
    f.emails
        .iter()
        .map(|e| e.value.trim())
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// The text of a birthday for a card of `version`.
fn birthday_line(b: Birthday, v4: bool) -> String {
    match (b.year, v4) {
        (Some(y), true) => format!("BDAY:{y:04}{:02}{:02}", b.month, b.day),
        (Some(y), false) => format!("BDAY:{y:04}-{:02}-{:02}", b.month, b.day),
        (None, true) => format!("BDAY:--{:02}{:02}", b.month, b.day),
        // vCard 3.0 has no date without a year: Apple's form, which SOGo
        // and phones read.
        (None, false) => format!(
            "BDAY;X-APPLE-OMIT-YEAR=1604:1604-{:02}-{:02}",
            b.month, b.day
        ),
    }
}

/// What [`apply`] gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The card text with the change.
    Changed(Vec<u8>),
    /// The fields are the card's already: nothing to write.
    Unchanged,
}

/// Writes the change from `base` to `fields` (both [`ContactFields::normalized`],
/// `fields` checked; `base` the stored card's [`editor_fields`]) into the
/// card `raw`, line by line, at `now` (Unix seconds, for `REV`).
///
/// # Errors
///
/// [`NotEditable`] when the card cannot be changed safely.
pub fn apply(
    raw: &[u8],
    base: &ContactFields,
    fields: &ContactFields,
    now: i64,
) -> Result<Applied, NotEditable> {
    apply_counted(raw, base, fields, now).0
}

/// [`apply`], with the units of work it took (tests).
#[allow(clippy::too_many_lines)] // one step per field, in the card's terms
pub(crate) fn apply_counted(
    raw: &[u8],
    base: &ContactFields,
    fields: &ContactFields,
    now: i64,
) -> (Result<Applied, NotEditable>, u64) {
    let (card, doc) = match open(raw) {
        Ok(opened) => opened,
        Err(why) => return (Err(why), 0),
    };
    let mut ed = Editor::new(doc);
    let done = |ed: &Editor<'_>, result: Result<Applied, NotEditable>| (result, ed.doc.work.get());

    // Repeating fields.
    let emails = |list: &[FieldEntry]| list.iter().cloned().map(Entry::Email).collect::<Vec<_>>();
    let phones = |list: &[FieldEntry]| list.iter().cloned().map(Entry::Phone).collect::<Vec<_>>();
    let places =
        |list: &[AddressEntry]| list.iter().cloned().map(Entry::Address).collect::<Vec<_>>();
    let same_value = |a: &Entry, b: &Entry| match (a, b) {
        (Entry::Email(x), Entry::Email(y)) | (Entry::Phone(x), Entry::Phone(y)) => {
            x.value == y.value
        }
        (Entry::Address(x), Entry::Address(y)) => x.same_place(y),
        _ => false,
    };
    for (name, old, new) in [
        ("EMAIL", emails(&base.emails), emails(&fields.emails)),
        ("TEL", phones(&base.phones), phones(&fields.phones)),
        ("ADR", places(&base.addresses), places(&fields.addresses)),
    ] {
        let changes = diff(&old, &new, same_value);
        ed.repeating(name, &changes);
        if ed.over() {
            return done(&ed, Err(NotEditable::TooLarge));
        }
    }

    // `N`: only the changed parts; prefix and suffix as written.
    let name_changed = base.given != fields.given
        || base.family != fields.family
        || base.additional != fields.additional;
    if name_changed {
        if let Some(i) = ed.doc.first_read("N") {
            let raw_value = ed.doc.raw_value(i);
            let mut parts: Vec<String> = split_escaped(&raw_value, ';')
                .into_iter()
                .map(str::to_owned)
                .collect();
            while parts.len() < 5 {
                parts.push(String::new());
            }
            for (k, o, n) in [
                (0, &base.family, &fields.family),
                (1, &base.given, &fields.given),
                (2, &base.additional, &fields.additional),
            ] {
                if o != n {
                    parts[k] = escape(n);
                }
            }
            let text = ed.doc.with_value(i, &parts.join(";"));
            ed.doc.set(i, Edit::Replace(text));
        } else {
            let line = format!(
                "N:{};{};{};;",
                escape(&fields.family),
                escape(&fields.given),
                escape(&fields.additional)
            );
            if let Some(i) = ed.doc.first_read("FN") {
                ed.doc.insert_after(i, line);
            } else {
                let end = ed.doc.end;
                ed.doc.insert_before(end, line);
            }
        }
    }

    // `FN`: follows the fields only when it was the name made from them
    // (or there is none); a shown name of the card's own stays.
    let before = auto_name(&card.name.prefix, base, &card.name.suffix);
    let after = auto_name(&card.name.prefix, fields, &card.name.suffix);
    let shown = card.formatted_name.clone();
    if (shown.is_empty() || shown == before) && !after.is_empty() && after != shown {
        ed.scalar("FN", Some(escape(&after)));
    }

    // `NICKNAME`: the first name of the list.
    if base.nickname != fields.nickname {
        match ed.doc.first_read("NICKNAME") {
            Some(i) => {
                let raw_value = ed.doc.raw_value(i);
                let mut parts: Vec<String> = split_escaped(&raw_value, ',')
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let at = parts.iter().position(|p| !unescape(p).trim().is_empty());
                match (at, fields.nickname.is_empty()) {
                    (Some(k), false) => parts[k] = escape(&fields.nickname),
                    (Some(k), true) => {
                        parts.remove(k);
                    }
                    (None, false) => parts.insert(0, escape(&fields.nickname)),
                    (None, true) => {}
                }
                parts.retain(|p| !unescape(p).trim().is_empty());
                if parts.is_empty() {
                    ed.remove(i);
                } else {
                    let text = ed.doc.with_value(i, &parts.join(","));
                    ed.doc.set(i, Edit::Replace(text));
                }
            }
            None => ed.scalar("NICKNAME", Some(escape(&fields.nickname))),
        }
    }

    // `ORG`: the organisation (the first part shown); its units kept. A
    // company with units is not cleared ([`check`] refuses it).
    if base.company != fields.company {
        match ed.doc.first_read("ORG") {
            Some(i) => {
                let raw_value = ed.doc.raw_value(i);
                let mut parts: Vec<String> = split_escaped(&raw_value, ';')
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let shown_parts = parts
                    .iter()
                    .filter(|p| !unescape(p).trim().is_empty())
                    .count();
                if fields.company.is_empty() {
                    if shown_parts <= 1 {
                        ed.remove(i);
                    }
                } else {
                    let at = parts
                        .iter()
                        .position(|p| !unescape(p).trim().is_empty())
                        .unwrap_or(0);
                    if parts.is_empty() {
                        parts.push(String::new());
                    }
                    if let Some(part) = parts.get_mut(at) {
                        *part = escape(&fields.company);
                    }
                    let text = ed.doc.with_value(i, &parts.join(";"));
                    ed.doc.set(i, Edit::Replace(text));
                }
            }
            None => {
                if !fields.company.is_empty() {
                    ed.scalar("ORG", Some(escape(&fields.company)));
                }
            }
        }
    }

    if base.title != fields.title {
        ed.scalar(
            "TITLE",
            (!fields.title.is_empty()).then(|| escape(&fields.title)),
        );
    }
    // The note as typed (the stored note itself was the base).
    if base.note != fields.note {
        ed.scalar(
            "NOTE",
            (!fields.note.is_empty()).then(|| escape(&fields.note)),
        );
    }

    // `BDAY`: the first line is replaced (one the reader could not read
    // too: a card has one birthday), or removed when it was read.
    if base.birthday != fields.birthday {
        let v4 = ed.v4;
        let first = ed.doc.first_read("BDAY");
        let read = first.is_some() && card.birthday.is_some();
        match (first, fields.birthday) {
            (Some(i), Some(b)) => ed.doc.set(i, Edit::Replace(birthday_line(b, v4))),
            (Some(i), None) if read => ed.remove(i),
            (None, Some(b)) => {
                let end = ed.doc.end;
                ed.doc.insert_before(end, birthday_line(b, v4));
            }
            _ => {}
        }
    }

    // `URL`: the first website shown.
    if base.website != fields.website {
        let lines: Vec<usize> = ed.doc.named("URL");
        let found = lines.iter().copied().find(|i| {
            read_one(&ed.doc, &ed.labels, *i)
                .is_some_and(|c| c.websites.first().is_some_and(|w| *w == base.website))
        });
        match (found, fields.website.is_empty()) {
            (Some(i), false) => {
                let text = ed.doc.with_value(i, &fields.website);
                ed.doc.set(i, Edit::Replace(text));
            }
            (Some(i), true) => ed.remove(i),
            (None, false) => {
                let line = format!("URL:{}", fields.website);
                if let Some(&i) = lines.first() {
                    ed.doc.insert_before(i, line);
                } else {
                    let end = ed.doc.end;
                    ed.doc.insert_before(end, line);
                }
            }
            (None, true) => {}
        }
    }

    ed.drop_orphan_labels();
    if ed.over() {
        return done(&ed, Err(NotEditable::TooLarge));
    }
    let changed = ed
        .doc
        .lines
        .iter()
        .any(|l| l.edit != Edit::Keep || !l.before.is_empty() || !l.after.is_empty());
    if !changed {
        return done(&ed, Ok(Applied::Unchanged));
    }
    set_rev(&mut ed.doc, now);
    let rendered = ed.doc.render();
    done(&ed, Ok(Applied::Changed(rendered)))
}

/// Sets `REV` (the first) to `now`, or adds it.
fn set_rev(doc: &mut Doc<'_>, now: i64) {
    let stamp = crate::dav::xml::ical_utc(now);
    if let Some(&i) = doc.named("REV").first() {
        let text = doc.with_value(i, &stamp);
        doc.set(i, Edit::Replace(text));
    } else {
        let end = doc.end;
        doc.insert_before(end, format!("REV:{stamp}"));
    }
}

/// A new card (vCard 3.0) with `uid` and `fields` (normalized and checked),
/// made at `now`.
pub fn new_card(uid: &str, fields: &ContactFields, now: i64) -> Vec<u8> {
    let template = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:{PRODID}\r\nUID:{}\r\nFN:\r\nN:;;;;\r\nREV:{}\r\n\
         END:VCARD\r\n",
        escape(uid),
        crate::dav::xml::ical_utc(now)
    );
    match apply(template.as_bytes(), &ContactFields::default(), fields, now) {
        Ok(Applied::Changed(bytes)) => bytes,
        _ => template.into_bytes(),
    }
}

/// The card `raw` with a new `UID` and `REV` (a copy saved in another
/// address book); `None` when it is not one card.
pub fn with_new_uid(raw: &[u8], uid: &str, now: i64) -> Option<Vec<u8>> {
    let mut doc = Doc::parse(raw)?;
    if let Some(&i) = doc.named("UID").first() {
        let text = doc.with_value(i, &escape(uid));
        doc.set(i, Edit::Replace(text));
    } else {
        let end = doc.end;
        doc.insert_before(end, format!("UID:{}", escape(uid)));
    }
    set_rev(&mut doc, now);
    Some(doc.render())
}

/// One content line of a card as written ([`content_lines`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardLine {
    /// Its property name, upper case (empty when the line does not parse).
    pub name: String,
    /// Its group as written (`item1`), if any.
    pub group: Option<String>,
    /// The line unfolded, without its line end.
    pub text: String,
}

impl CardLine {
    /// The line without its group (`item1.URL:…` gives `URL:…`).
    pub(crate) fn ungrouped(&self) -> &str {
        match &self.group {
            Some(g) => self.text.get(g.len() + 1..).unwrap_or(&self.text),
            None => &self.text,
        }
    }
}

/// The content lines of card `raw` (between `BEGIN:VCARD` and `END:VCARD`),
/// unfolded, in order; `None` when it is not one card of UTF-8 lines.
pub(crate) fn content_lines(raw: &[u8]) -> Option<Vec<CardLine>> {
    let doc = Doc::parse(raw)?;
    Some(
        doc.content()
            .filter(|l| !l.text.trim().is_empty())
            .map(|l| CardLine {
                name: l.name.clone(),
                // As written (the parser gives it upper case): the text
                // before the first dot, which comes before the name.
                group: l.group.as_ref().and_then(|_| {
                    l.text
                        .find('.')
                        .and_then(|dot| l.text.get(..dot))
                        .map(str::to_owned)
                }),
                text: l.text.clone(),
            })
            .collect(),
    )
}

/// The card `raw` with every content line named one of `drop` (upper case)
/// left out and the (unfolded) lines `add` written before `END:VCARD`,
/// folded; every other line byte for byte. `REV` is set to `now` when
/// anything changed. `None` when it is not one card.
pub(crate) fn with_lines(raw: &[u8], drop: &[&str], add: &[String], now: i64) -> Option<Vec<u8>> {
    let mut doc = Doc::parse(raw)?;
    let mut changed = false;
    for name in drop {
        for i in doc.named(name) {
            doc.set(i, Edit::Remove);
            changed = true;
        }
    }
    let end = doc.end;
    for line in add {
        doc.insert_before(end, line.clone());
        changed = true;
    }
    if !changed {
        return Some(raw.to_vec());
    }
    set_rev(&mut doc, now);
    Some(doc.render())
}

/// A random `UID` (a version 4 UUID, lower case).
///
/// # Errors
///
/// When the system has no randomness to give.
pub(crate) fn new_uid() -> crate::error::Result<String> {
    let mut b = [0u8; 16];
    crate::tls::random_bytes(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = b.iter().fold(String::with_capacity(32), |mut s, x| {
        use std::fmt::Write as _;
        let _ = write!(s, "{x:02x}");
        s
    });
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex.get(..8).unwrap_or(""),
        hex.get(8..12).unwrap_or(""),
        hex.get(12..16).unwrap_or(""),
        hex.get(16..20).unwrap_or(""),
        hex.get(20..).unwrap_or("")
    ))
}

/// The year of `now` (Unix seconds, UTC).
pub fn year_of(now: i64) -> u16 {
    crate::dav::xml::ical_utc(now)
        .get(..4)
        .and_then(|y| y.parse().ok())
        .unwrap_or(2026)
}
