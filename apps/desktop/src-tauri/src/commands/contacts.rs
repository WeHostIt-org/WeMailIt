//! Contacts, round one: `mail_address_books`, `mail_contacts_sync`,
//! `mail_contacts_sync_status`, `mail_contacts_query`, `mail_contact`,
//! `mail_contacts_complete`, `mail_contacts_senders`,
//! `mail_contacts_forget_recent` and (round three, lists)
//! `mail_contacts_recipients`, the local owner's address books
//! found and synced through the DAV base ([`wemailit_core::contacts`]). The
//! server's `/mail/address-books`, `/mail/accounts/{accountId}/contacts/sync`
//! and `/mail/contacts/...` routes
//! (`crates/wemailit-server/src/api/contacts.rs`), with the same wire shapes,
//! validation and error mapping.
//!
//! Every command counts towards its window before anything is looked at:
//! `contacts` (300 a minute, the server's `mail_contacts`) for the reads,
//! `contacts_complete` (300 a minute, `mail_contacts_complete`) for
//! completion, `contacts_sync` (20 in 5 minutes, `mail_contacts_sync`) for
//! starting a sync. Search words, addresses and names are never logged.
//!
//! All contact text comes from the mail server: the web client shows it as
//! text only. Photos are `data:` URLs of a sniffed PNG, JPEG, GIF or WebP
//! (never SVG), at most 1 MiB.

use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::contacts::edit::{ContactFields, FieldEntry};
use wemailit_core::contacts::vcard::{
    Card, CardProblem, CardVersion, Label, LabelKind, PhotoProblem, Unreadable,
};
use wemailit_core::contacts::{
    AccountBooks, Completion, ContactCard, ContactList, ContactQuery, ContactShow, ContactSort,
    ContactSummary, ContactsOutcome, ContactsSync, ContactsSyncState, Recipients, SenderMatch,
    SenderQuery, MAX_COMPLETIONS, MAX_CONTACTS_PAGE, MAX_QUERY_CHARS, MAX_QUERY_WORDS,
    MAX_RECIPIENT_IDS, MAX_SENDERS, MAX_SENDER_CHARS,
};
use wemailit_core::{AccountId, DavCollectionId, DavItemId};

use super::error::{mail_error, CommandError, FieldError};
use super::mail::{id, parse, MailHost};
use super::wire::{AccountArgs, NoArgs};

/// How long `mail_contacts_sync` waits before answering with where the sync
/// stands (the server's `CONTACTS_SYNC_WAIT`).
pub const CONTACTS_SYNC_WAIT: Duration = Duration::from_secs(2);

/// Default page size of `mail_contacts_query` (the server's).
pub const DEFAULT_CONTACTS_PAGE: u32 = 200;

/// Default suggestions per group of `mail_contacts_complete` (the server's).
pub const DEFAULT_COMPLETIONS: u32 = 8;

/// The contacts command names, in [`dispatch`] order.
pub const CONTACTS_COMMANDS: &[&str] = &[
    "mail_address_books",
    "mail_contacts_sync",
    "mail_contacts_sync_status",
    "mail_contacts_query",
    "mail_contact",
    "mail_contacts_complete",
    "mail_contacts_senders",
    "mail_contacts_forget_recent",
    "mail_contacts_recipients",
];

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The address books of every account the session sees.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBooksView {
    /// One entry per mail account, in the order of `GET /mail/accounts`.
    pub accounts: Vec<AccountBooksView>,
}

/// The address books of one account.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBooksView {
    /// Mail account id.
    pub account_id: String,
    /// Its address books, in the order found (empty before the first sync).
    pub books: Vec<AddressBookView>,
    /// Its contacts sync.
    pub sync: ContactsSyncView,
}

/// An address book.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBookView {
    /// Address book id.
    pub id: String,
    /// Mail account id.
    pub account_id: String,
    /// Its name on the mail server (show as text only), or the last part of
    /// its address when it has none.
    pub name: String,
    /// The mail server does not let this account change it: WeMailIt
    /// refuses every change to it.
    pub read_only: bool,
    /// The account's own default address book (`SOGo`'s `personal` book,
    /// told from its address on the mail server, never from its name). At
    /// most one per account; `false` for every book when it cannot be told.
    pub personal: bool,
    /// Contacts stored (lists left out).
    pub contacts: u32,
    /// When it was last brought up to date completely (Unix seconds).
    pub last_synced_at: Option<i64>,
}

/// Where a contacts sync stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactsSyncStateName {
    /// None since the server started.
    Idle,
    /// Running.
    Running,
    /// Ended (see `outcome`).
    Finished,
}

/// How a contacts sync ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactsOutcomeName {
    /// The address books were found and synced.
    Synced,
    /// No contacts service was found on the account's mail host (`tried`
    /// lists what was asked).
    NoneFound,
    /// The mail server refused the saved mailbox password for contacts (an
    /// app password without contacts access, or contacts switched off).
    SignInRefused,
    /// The contacts service could not be reached or used (`reason`).
    Unavailable,
    /// A storage limit was reached (`limit`); what was stored is kept.
    TooLargeToKeep,
    /// Another problem (`error`).
    Failed,
}

/// The contacts sync of an account.
#[allow(clippy::struct_excessive_bools)] // the wire shape, one flag per fact
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactsSyncView {
    /// Idle, running or finished.
    pub state: ContactsSyncStateName,
    /// Contacts of the account stored now (lists left out).
    pub contacts: u32,
    /// While running: when it started (Unix seconds).
    pub started_at: Option<i64>,
    /// While running: still finding the address books.
    pub finding: bool,
    /// While running: address books done so far.
    pub books_done: u32,
    /// While running: address books found (0 while finding).
    pub books_total: u32,
    /// When finished: when it ended (Unix seconds).
    pub finished_at: Option<i64>,
    /// When finished: how.
    pub outcome: Option<ContactsOutcomeName>,
    /// `synced`: whether every address book is completely up to date.
    pub complete: bool,
    /// `none_found`: the addresses asked, always on the account's own mail
    /// host, and what each gave (`not_found`, `redirect_refused`, `not_dav`,
    /// `no_principal`, `no_home`).
    pub tried: Vec<TriedView>,
    /// `unavailable`: `unreachable`, `no_answer`, `not_https`, `tls` or
    /// `not_allowed`.
    pub reason: Option<String>,
    /// `too_large_to_keep`: `collection`, `account` or `owner`.
    pub limit: Option<String>,
    /// `failed`: the error code (`mail_authentication_failed` when no
    /// mailbox password is saved, `busy`, `internal`, …).
    pub error_code: Option<String>,
    /// `failed`: a fixed message to show.
    pub error_message: Option<String>,
    /// A contacts sync of the account runs now (asked for or background
    /// sync's); the same as `state` being `running`.
    pub running: bool,
    /// The running sync was started by background sync.
    pub background: bool,
    /// When the account's contacts were last brought up to date (Unix
    /// seconds; the latest of its address books), also after a restart.
    pub last_synced_at: Option<i64>,
}

/// One address tried while looking for address books.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriedView {
    /// The address (`https://<mail host>/.well-known/carddav` and the like).
    pub url: String,
    /// What it gave.
    pub reason: String,
}

/// Turns a value serialised as a plain string (a `snake_case` enum) into it.
fn wire_name<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl ContactsSyncView {
    fn of(sync: ContactsSync) -> Self {
        let mut view = Self {
            state: ContactsSyncStateName::Idle,
            contacts: sync.contacts,
            started_at: None,
            finding: false,
            books_done: 0,
            books_total: 0,
            finished_at: None,
            outcome: None,
            complete: false,
            tried: Vec::new(),
            reason: None,
            limit: None,
            error_code: None,
            error_message: None,
            running: sync.running(),
            background: sync.background,
            last_synced_at: sync.last_synced_at,
        };
        match sync.state {
            ContactsSyncState::Idle => {}
            ContactsSyncState::Running {
                started_at,
                finding,
                books_done,
                books_total,
            } => {
                view.state = ContactsSyncStateName::Running;
                view.started_at = Some(started_at);
                view.finding = finding;
                view.books_done = books_done;
                view.books_total = books_total;
            }
            ContactsSyncState::Finished { at, outcome } => {
                view.state = ContactsSyncStateName::Finished;
                view.finished_at = Some(at);
                view.outcome = Some(match outcome {
                    ContactsOutcome::Synced { complete, .. } => {
                        view.complete = complete;
                        ContactsOutcomeName::Synced
                    }
                    ContactsOutcome::NoneFound { tried } => {
                        view.tried = tried
                            .into_iter()
                            .map(|t| TriedView {
                                url: t.url,
                                reason: wire_name(&t.reason),
                            })
                            .collect();
                        ContactsOutcomeName::NoneFound
                    }
                    ContactsOutcome::SignInRefused => ContactsOutcomeName::SignInRefused,
                    ContactsOutcome::Unavailable { reason } => {
                        view.reason = Some(wire_name(&reason));
                        ContactsOutcomeName::Unavailable
                    }
                    ContactsOutcome::TooLargeToKeep { limit } => {
                        view.limit = Some(wire_name(&limit));
                        ContactsOutcomeName::TooLargeToKeep
                    }
                    ContactsOutcome::Failed { error } => {
                        view.error_code = Some(error.code.as_str().to_owned());
                        view.error_message = Some(failed_message(error.code));
                        ContactsOutcomeName::Failed
                    }
                });
            }
        }
        view
    }
}

/// The fixed text of a contacts sync that failed for another reason.
fn failed_message(code: wemailit_core::ErrorCode) -> String {
    use wemailit_core::ErrorCode as C;
    match code {
        C::AuthenticationFailed => {
            "No mailbox password is saved for this account. Sign in with your Mail Account again."
        }
        C::Busy => "The mail server connection is busy. Try again in a moment.",
        C::Timeout => "The mail server did not answer in time.",
        _ => "The contacts could not be synced. Try again later.",
    }
    .to_owned()
}

fn books_view(list: Vec<AccountBooks>) -> AddressBooksView {
    AddressBooksView {
        accounts: list
            .into_iter()
            .map(|a| AccountBooksView {
                account_id: a.account.0.to_string(),
                books: a
                    .books
                    .into_iter()
                    .map(|b| AddressBookView {
                        id: b.id.0.to_string(),
                        account_id: b.account.0.to_string(),
                        name: b.name,
                        read_only: b.read_only,
                        personal: b.personal,
                        contacts: b.contacts,
                        last_synced_at: b.last_synced_at,
                    })
                    .collect(),
                sync: ContactsSyncView::of(a.sync),
            })
            .collect(),
    }
}

/// A contact in a list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactSummaryView {
    /// Contact id.
    pub id: String,
    /// Address book id.
    pub book_id: String,
    /// Mail account id.
    pub account_id: String,
    /// The name to show (empty: none; show the email address or company).
    pub name: String,
    /// The name as listed in the order asked for ("Okafor, Mira" by last
    /// name).
    pub listed_name: String,
    /// The letter heading it is under (`A` to `Z`, or `#`).
    pub letter: String,
    /// The first email address.
    pub email: Option<String>,
    /// The company.
    pub company: String,
    /// Its address book is read-only on the server.
    pub read_only: bool,
    /// A contact list, not a person.
    pub list: bool,
    /// A list's members (0 for a person).
    pub members: u32,
}

pub(super) fn summary_view(s: ContactSummary) -> ContactSummaryView {
    ContactSummaryView {
        id: s.id.0.to_string(),
        book_id: s.book.0.to_string(),
        account_id: s.account.0.to_string(),
        name: s.name,
        listed_name: s.listed_name,
        letter: s.letter,
        email: s.email,
        company: s.company,
        read_only: s.read_only,
        list: s.list,
        members: s.members,
    }
}

/// The server's `ListMemberView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListMemberView {
    /// The member's contact id; `null` for a plain address.
    pub contact_id: Option<String>,
    /// The contact's name (a plain address: empty, or the name a SOGo list
    /// saved with it).
    pub name: String,
    /// The address used; `null` when none.
    pub address: Option<String>,
    /// The member's key: name it in `remove` of `mail_list_update` to take
    /// the member out.
    pub key: Option<String>,
}

/// The server's `ListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListView {
    /// The members, in the list's order (at most 1,000).
    pub members: Vec<ListMemberView>,
    /// Members not found in the list's address book.
    pub not_found: u32,
    /// Members that are lists themselves (not expanded).
    pub nested: u32,
    /// Members past the first 1,000.
    pub more: u32,
}

fn list_view(l: ContactList) -> ListView {
    ListView {
        members: l
            .members
            .into_iter()
            .map(|m| ListMemberView {
                contact_id: m.contact.map(|id| id.0.to_string()),
                name: m.name,
                address: m.address,
                key: m.key,
            })
            .collect(),
        not_found: l.not_found,
        nested: l.nested,
        more: l.more,
    }
}

/// A page of contacts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactPageView {
    /// The contacts.
    pub items: Vec<ContactSummaryView>,
    /// How many match in all.
    pub total: u32,
    /// Skipped.
    pub offset: u32,
    /// Page size.
    pub limit: u32,
}

/// The label of an email address, phone number or postal address.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelView {
    /// `work`, `home`, `mobile`, `fax`, `other` or `custom`.
    pub kind: String,
    /// For `custom`: the card's own label (show as text only).
    pub custom: Option<String>,
}

fn label_view(label: &Label) -> LabelView {
    LabelView {
        kind: label.kind.as_str().to_owned(),
        custom: if label.kind == LabelKind::Custom {
            label.custom.clone()
        } else {
            None
        },
    }
}

/// An email address of a contact.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEmailView {
    /// Label.
    pub label: LabelView,
    /// The address (it passed the same check as an address typed in a new
    /// message).
    pub address: String,
}

/// A phone number of a contact.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPhoneView {
    /// Label.
    pub label: LabelView,
    /// The number as written.
    pub text: String,
    /// The number for `tel:` and `sms:` links (`+` and 3 to 20 digits), only
    /// when the number is plain digits and `+ ( ) - . /` and spaces.
    pub dial: Option<String>,
}

/// A postal address of a contact.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAddressView {
    /// Label.
    pub label: LabelView,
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

/// A birthday; the year is optional.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BirthdayView {
    /// Year, if the card gives one.
    pub year: Option<u16>,
    /// Month, 1 to 12.
    pub month: u8,
    /// Day, 1 to 31.
    pub day: u8,
}

/// The parts of a contact's name.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamePartsView {
    /// Family name.
    pub family: String,
    /// Given name.
    pub given: String,
    /// Additional names.
    pub additional: String,
    /// Prefix.
    pub prefix: String,
    /// Suffix.
    pub suffix: String,
}

/// What WeMailIt reads of a contact's card. Every text is the server's: show
/// it as text only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardView {
    /// `2.1`, `3.0`, `4.0` or `other`.
    pub version: String,
    /// A vCard 2.1 card: old encodings are not decoded, so some fields may
    /// be left out (counted in `unknownCount`).
    pub old_version: bool,
    /// The formatted name (`FN`).
    pub formatted_name: String,
    /// The name's parts (`N`).
    pub name: NamePartsView,
    /// Nickname.
    pub nickname: String,
    /// Company.
    pub company: String,
    /// Job title.
    pub title: String,
    /// Email addresses, the preferred first (at most 50).
    pub emails: Vec<CardEmailView>,
    /// Phone numbers (at most 50).
    pub phones: Vec<CardPhoneView>,
    /// Postal addresses (at most 50).
    pub addresses: Vec<CardAddressView>,
    /// Birthday.
    pub birthday: Option<BirthdayView>,
    /// Websites: `http` and `https` URLs only.
    pub websites: Vec<String>,
    /// Notes.
    pub note: String,
    /// The card has a photo (shown or not).
    pub has_photo: bool,
    /// The photo, as a `data:` URL of a PNG, JPEG, GIF or WebP picture whose
    /// type was read from its bytes (never SVG), at most 1 MiB and 16
    /// million pixels.
    pub photo: Option<String>,
    /// Why the photo is not shown: `remote` (a link, never fetched),
    /// `too_large`, `not_picture` or `unreadable`.
    pub photo_problem: Option<String>,
    /// Fields WeMailIt cannot show; they stay on the server unchanged.
    pub unknown_count: u32,
    /// What they are: their property names only (such as `X-SOCIALPROFILE`;
    /// never values), each once, at most 50.
    pub unknown: Vec<String>,
}

fn card_view(card: Card) -> CardView {
    let photo = card.photo.map(|p| {
        format!(
            "data:{};base64,{}",
            p.mime,
            base64::engine::general_purpose::STANDARD.encode(&p.bytes)
        )
    });
    CardView {
        version: match card.version {
            CardVersion::V21 => "2.1",
            CardVersion::V3 => "3.0",
            CardVersion::V4 => "4.0",
            CardVersion::Other => "other",
        }
        .to_owned(),
        old_version: card.problem == Some(CardProblem::OldVersion),
        formatted_name: card.formatted_name,
        name: NamePartsView {
            family: card.name.family,
            given: card.name.given,
            additional: card.name.additional,
            prefix: card.name.prefix,
            suffix: card.name.suffix,
        },
        nickname: card.nickname,
        company: card.company,
        title: card.title,
        emails: card
            .emails
            .iter()
            .map(|e| CardEmailView {
                label: label_view(&e.label),
                address: e.address.clone(),
            })
            .collect(),
        phones: card
            .phones
            .iter()
            .map(|p| CardPhoneView {
                label: label_view(&p.label),
                text: p.text.clone(),
                dial: p.dial.clone(),
            })
            .collect(),
        addresses: card
            .addresses
            .iter()
            .map(|a| CardAddressView {
                label: label_view(&a.label),
                street: a.street.clone(),
                locality: a.locality.clone(),
                region: a.region.clone(),
                code: a.code.clone(),
                country: a.country.clone(),
            })
            .collect(),
        birthday: card.birthday.map(|b| BirthdayView {
            year: b.year,
            month: b.month,
            day: b.day,
        }),
        websites: card.websites,
        note: card.note,
        has_photo: card.has_photo,
        photo,
        photo_problem: card.photo_problem.map(|p| {
            match p {
                PhotoProblem::Remote => "remote",
                PhotoProblem::TooLarge => "too_large",
                PhotoProblem::NotPicture => "not_picture",
                PhotoProblem::Unreadable => "unreadable",
            }
            .to_owned()
        }),
        unknown_count: card.unknown_count,
        unknown: card.unknown,
    }
}

/// One contact.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactView {
    /// As listed.
    pub summary: ContactSummaryView,
    /// The name of its address book.
    pub book_name: String,
    /// The card as read, or `null` when it cannot be read (`unreadable`).
    pub card: Option<CardView>,
    /// Why the card cannot be read: `not_vcard`, `encoding`, `nested` or
    /// `too_long`. It stays on the server unchanged.
    pub unreadable: Option<String>,
    /// The version read (the server's `ETag`): sent back with a change.
    pub revision: Option<String>,
    /// WeMailIt can change this card.
    pub editable: bool,
    /// Why not: `read_only_book`, `unreadable`, `old_version`,
    /// `undecodable`, `no_version`, `too_large`, `not_kept` or `list`.
    pub not_editable: Option<String>,
    /// What the editor starts from (`null` when not editable): sent back
    /// unchanged as `base`.
    pub fields: Option<ContactFieldsView>,
    /// Fields the editor must send back unchanged.
    pub locked_fields: Vec<String>,
    /// A list's members (`null` for a person).
    pub list: Option<ListView>,
}

/// The server's `FieldEntryView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldEntryView {
    /// Its label.
    pub label: LabelView,
    /// The address or number.
    pub value: String,
}

/// The server's `AddressEntryView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressEntryView {
    /// Its label.
    pub label: LabelView,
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

/// The server's `ContactFieldsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactFieldsView {
    /// Given name.
    pub given: String,
    /// Family name.
    pub family: String,
    /// Middle names.
    pub additional: String,
    /// Nickname.
    pub nickname: String,
    /// Company.
    pub company: String,
    /// Job title.
    pub title: String,
    /// Email addresses.
    pub emails: Vec<FieldEntryView>,
    /// Phone numbers.
    pub phones: Vec<FieldEntryView>,
    /// Postal addresses.
    pub addresses: Vec<AddressEntryView>,
    /// Birthday.
    pub birthday: Option<BirthdayView>,
    /// Website.
    pub website: String,
    /// Notes.
    pub note: String,
}

pub(super) fn fields_view(f: &ContactFields) -> ContactFieldsView {
    let entry = |e: &FieldEntry| FieldEntryView {
        label: label_view(&e.label),
        value: e.value.clone(),
    };
    ContactFieldsView {
        given: f.given.clone(),
        family: f.family.clone(),
        additional: f.additional.clone(),
        nickname: f.nickname.clone(),
        company: f.company.clone(),
        title: f.title.clone(),
        emails: f.emails.iter().map(entry).collect(),
        phones: f.phones.iter().map(entry).collect(),
        addresses: f
            .addresses
            .iter()
            .map(|a| AddressEntryView {
                label: label_view(&a.label),
                street: a.street.clone(),
                locality: a.locality.clone(),
                region: a.region.clone(),
                code: a.code.clone(),
                country: a.country.clone(),
            })
            .collect(),
        birthday: f.birthday.map(|b| BirthdayView {
            year: b.year,
            month: b.month,
            day: b.day,
        }),
        website: f.website.clone(),
        note: f.note.clone(),
    }
}

pub(super) fn contact_view(c: ContactCard) -> ContactView {
    let (card, unreadable) = match c.card {
        Ok(card) => (Some(card_view(*card)), None),
        Err(why) => (
            None,
            Some(
                match why {
                    Unreadable::NotVCard => "not_vcard",
                    Unreadable::Encoding => "encoding",
                    Unreadable::Nested => "nested",
                    Unreadable::TooLong => "too_long",
                }
                .to_owned(),
            ),
        ),
    };
    ContactView {
        summary: summary_view(c.summary),
        book_name: c.book_name,
        card,
        unreadable,
        revision: c.revision,
        editable: c.editable.is_ok(),
        not_editable: c.editable.err().map(|why| why.as_str().to_owned()),
        locked_fields: c.fields.as_ref().map_or_else(Vec::new, |f| {
            f.locked.iter().map(|l| (*l).to_owned()).collect()
        }),
        fields: c.fields.as_ref().map(|f| fields_view(&f.fields)),
        list: c.list.map(list_view),
    }
}

/// A contact's address suggested by completion.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionContactView {
    /// Contact id.
    pub contact_id: String,
    /// The contact's name.
    pub name: String,
    /// The address (each address of a contact is its own suggestion).
    pub address: String,
    /// The address's label.
    pub label: Option<LabelView>,
    /// Its address book's name.
    pub book_name: String,
    /// When a message was last sent to it (Unix seconds).
    pub last_sent_at: Option<i64>,
}

/// An address a message was sent to that is not a contact's.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentAddressView {
    /// The address.
    pub address: String,
    /// The name it was written with.
    pub name: Option<String>,
    /// When (Unix seconds).
    pub last_sent_at: i64,
}

/// The server's `CompletionListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionListView {
    /// The list's contact id.
    pub contact_id: String,
    /// Its name.
    pub name: String,
    /// How many members it has.
    pub members: u32,
    /// Its address book's name.
    pub book_name: String,
}

/// Address completion.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionView {
    /// Contacts, written to lately first.
    pub contacts: Vec<CompletionContactView>,
    /// Lists, by name.
    pub lists: Vec<CompletionListView>,
    /// Recently Written To.
    pub recent: Vec<RecentAddressView>,
}

fn completion_view(c: Completion) -> CompletionView {
    CompletionView {
        lists: c
            .lists
            .into_iter()
            .map(|l| CompletionListView {
                contact_id: l.contact.0.to_string(),
                name: l.name,
                members: l.members,
                book_name: l.book_name,
            })
            .collect(),
        contacts: c
            .contacts
            .into_iter()
            .map(|c| CompletionContactView {
                contact_id: c.contact.0.to_string(),
                name: c.name,
                address: c.address,
                label: c.label.as_ref().map(label_view),
                book_name: c.book_name,
                last_sent_at: c.last_sent_at,
            })
            .collect(),
        recent: c
            .recent
            .into_iter()
            .map(|r| RecentAddressView {
                address: r.address,
                name: r.name,
                last_sent_at: r.last_sent_at,
            })
            .collect(),
    }
}

/// The contact saved with a sender's address.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSenderView {
    /// Contact id.
    pub contact_id: String,
    /// The saved name.
    pub name: String,
    /// Its address book's name.
    pub book_name: String,
    /// Its address book is read-only for the account (shared): the name
    /// was saved by someone else. Own writable books are preferred.
    pub read_only: bool,
}

/// A contact whose name a sender gives from another address.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameClashView {
    /// Contact id.
    pub contact_id: String,
    /// Its saved name.
    pub name: String,
    /// Its saved addresses (at most 5).
    pub addresses: Vec<String>,
}

/// What the contacts say about one sender.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SenderMatchView {
    /// The address checked, as sent.
    pub address: String,
    /// The contact saved with this address (case ignored).
    pub saved: Option<SavedSenderView>,
    /// When the address is not saved: a contact whose name equals the name
    /// the sender gives (case, spaces and accents ignored). Show the real
    /// address with a warning.
    pub name_clash: Option<NameClashView>,
}

/// The sender check.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendersView {
    /// One entry per sender asked about, in the same order.
    pub senders: Vec<SenderMatchView>,
}

fn sender_view(m: SenderMatch) -> SenderMatchView {
    SenderMatchView {
        address: m.address,
        saved: m.saved.map(|s| SavedSenderView {
            contact_id: s.contact.0.to_string(),
            name: s.name,
            book_name: s.book_name,
            read_only: s.read_only,
        }),
        name_clash: m.name_clash.map(|c| NameClashView {
            contact_id: c.contact.0.to_string(),
            name: c.name,
            addresses: c.addresses,
        }),
    }
}

/// The server's `RecipientView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientView {
    /// The name (empty: none).
    pub name: String,
    /// The address.
    pub address: String,
}

/// The server's `RecipientsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsView {
    /// Each address once, in the order asked (at most 1,000).
    pub recipients: Vec<RecipientView>,
    /// People or members left out without an email address.
    pub without_address: u32,
    /// List members not found in the list's address book.
    pub not_found: u32,
    /// List members that are lists themselves (not expanded).
    pub nested: u32,
    /// List members past the first 1,000 of their list (not read).
    pub more: u32,
    /// Stopped early (1,000 addresses, or 5,000 list members looked at):
    /// the rest were left out.
    pub truncated: bool,
}

fn recipients_view(r: Recipients) -> RecipientsView {
    RecipientsView {
        recipients: r
            .recipients
            .into_iter()
            .map(|r| RecipientView {
                name: r.name,
                address: r.address,
            })
            .collect(),
        without_address: r.without_address,
        not_found: r.not_found,
        nested: r.nested,
        more: r.more,
        truncated: r.truncated,
    }
}

/// How many addresses were forgotten.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgottenView {
    /// Addresses removed from Recently Written To.
    pub forgotten: u32,
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// The order of a contacts list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum ContactSortName {
    /// By first name.
    #[default]
    FirstName,
    /// By last name.
    LastName,
}

/// Which cards a contacts list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum ContactShowName {
    /// People and lists.
    #[default]
    All,
    /// People only.
    People,
    /// Lists only.
    Lists,
}

/// The server's `ContactQueryRequest` (ids as numbers, as in every command).
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactQueryRequest {
    /// People, lists or both.
    #[serde(default)]
    pub show: ContactShowName,
    /// Search words (at most 200 characters and 10 words).
    #[serde(default)]
    pub q: String,
    /// Only this account.
    #[serde(default)]
    pub account_id: Option<i64>,
    /// Only this address book.
    #[serde(default)]
    pub book_id: Option<i64>,
    /// The order.
    #[serde(default)]
    pub sort: ContactSortName,
    /// Contacts to skip.
    #[serde(default)]
    pub offset: u32,
    /// Page size, 1 to 500.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `{ request }` of `mail_contacts_query`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryArgs {
    /// The server's body.
    pub request: ContactQueryRequest,
}

/// `{ contactId }` of `mail_contact`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactArgs {
    /// Contact id.
    pub contact_id: i64,
}

/// The server's `CompleteRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteRequest {
    /// What was typed.
    pub q: String,
    /// Suggestions per group, 1 to 10.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `{ request }` of `mail_contacts_complete`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteArgs {
    /// The server's body.
    pub request: CompleteRequest,
}

/// One sender to check.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SenderRequest {
    /// The address.
    pub address: String,
    /// The name given.
    #[serde(default)]
    pub name: Option<String>,
}

/// The server's `SendersRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendersRequest {
    /// At most 200.
    pub senders: Vec<SenderRequest>,
}

/// `{ request }` of `mail_contacts_senders`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendersArgs {
    /// The server's body.
    pub request: SendersRequest,
}

/// The server's `RecipientsRequest` (ids as numbers).
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientsRequest {
    /// Contact and list ids, 1 to 500.
    pub ids: Vec<i64>,
}

/// `{ request }` of `mail_contacts_recipients`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientsArgs {
    /// The server's body.
    pub request: RecipientsRequest,
}

/// The server's `ForgetRecentRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetRecentRequest {
    /// One address.
    #[serde(default)]
    pub address: Option<String>,
    /// Every address.
    #[serde(default)]
    pub all: bool,
}

/// `{ request }` of `mail_contacts_forget_recent`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetArgs {
    /// The server's body.
    pub request: ForgetRecentRequest,
}

fn problem(field: &str, code: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn over_limits(text: &str) -> bool {
    text.chars().count() > MAX_QUERY_CHARS || text.split_whitespace().count() > MAX_QUERY_WORDS
}

fn too_long(field: &str) -> FieldError {
    problem(
        field,
        "too_long",
        &format!("Use at most {MAX_QUERY_CHARS} characters and {MAX_QUERY_WORDS} words."),
    )
}

fn checked(errors: Vec<FieldError>) -> Result<(), CommandError> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(CommandError::validation(errors))
    }
}

fn to_json<T: Serialize>(result: Result<T, CommandError>) -> Result<Value, CommandError> {
    serde_json::to_value(result?).map_err(|_| CommandError::internal())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs contacts command `name` (one of [`CONTACTS_COMMANDS`]) with `args`.
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_address_books" => to_json(address_books(host, parse(args)?).await),
        "mail_contacts_sync" => to_json(start_sync(host, parse(args)?).await),
        "mail_contacts_sync_status" => to_json(sync_status(host, parse(args)?).await),
        "mail_contacts_query" => to_json(query(host, parse(args)?).await),
        "mail_contact" => to_json(contact(host, parse(args)?).await),
        "mail_contacts_complete" => to_json(complete(host, parse(args)?).await),
        "mail_contacts_senders" => to_json(senders(host, parse(args)?).await),
        "mail_contacts_forget_recent" => to_json(forget_recent(host, parse(args)?).await),
        "mail_contacts_recipients" => to_json(recipients(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn address_books(host: &MailHost, _: NoArgs) -> Result<AddressBooksView, CommandError> {
    host.hit_contacts()?;
    let list = host
        .mail()?
        .address_books()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(books_view(list))
}

async fn start_sync(host: &MailHost, args: AccountArgs) -> Result<ContactsSyncView, CommandError> {
    host.hit_contacts_sync()?;
    let account = AccountId(id(args.account_id)?);
    let sync = host
        .mail()?
        .sync_contacts(account, CONTACTS_SYNC_WAIT)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(ContactsSyncView::of(sync))
}

async fn sync_status(host: &MailHost, args: AccountArgs) -> Result<ContactsSyncView, CommandError> {
    host.hit_contacts()?;
    let account = AccountId(id(args.account_id)?);
    let sync = host
        .mail()?
        .contacts_sync(account)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(ContactsSyncView::of(sync))
}

async fn query(host: &MailHost, args: QueryArgs) -> Result<ContactPageView, CommandError> {
    host.hit_contacts()?;
    let request = args.request;
    let account = request.account_id.map(id).transpose()?.map(AccountId);
    let book = request.book_id.map(id).transpose()?.map(DavCollectionId);
    let limit = request.limit.unwrap_or(DEFAULT_CONTACTS_PAGE);
    let mut errors = Vec::new();
    if over_limits(&request.q) {
        errors.push(too_long("q"));
    }
    if limit == 0 || limit > MAX_CONTACTS_PAGE {
        errors.push(problem(
            "limit",
            "invalid",
            &format!("Use a whole number from 1 to {MAX_CONTACTS_PAGE}."),
        ));
    }
    checked(errors)?;
    let page = host
        .mail()?
        .contacts(ContactQuery {
            account,
            book,
            show: match request.show {
                ContactShowName::All => ContactShow::All,
                ContactShowName::People => ContactShow::People,
                ContactShowName::Lists => ContactShow::Lists,
            },
            text: request.q,
            sort: match request.sort {
                ContactSortName::FirstName => ContactSort::FirstName,
                ContactSortName::LastName => ContactSort::LastName,
            },
            offset: request.offset,
            limit,
        })
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(ContactPageView {
        items: page.items.into_iter().map(summary_view).collect(),
        total: page.total,
        offset: page.offset,
        limit,
    })
}

async fn contact(host: &MailHost, args: ContactArgs) -> Result<ContactView, CommandError> {
    host.hit_contacts()?;
    let contact = DavItemId(id(args.contact_id)?);
    let card = host
        .mail()?
        .contact(contact)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(contact_view(card))
}

async fn complete(host: &MailHost, args: CompleteArgs) -> Result<CompletionView, CommandError> {
    host.hit_contacts_complete()?;
    let request = args.request;
    let limit = request.limit.unwrap_or(DEFAULT_COMPLETIONS);
    let mut errors = Vec::new();
    if over_limits(&request.q) {
        errors.push(too_long("q"));
    }
    let max = u32::try_from(MAX_COMPLETIONS).unwrap_or(u32::MAX);
    if limit == 0 || limit > max {
        errors.push(problem(
            "limit",
            "invalid",
            &format!("Use a whole number from 1 to {MAX_COMPLETIONS}."),
        ));
    }
    checked(errors)?;
    if request.q.trim().is_empty() {
        return Ok(completion_view(Completion::default()));
    }
    let found = host
        .mail()?
        .complete_addresses(request.q, limit)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(completion_view(found))
}

async fn senders(host: &MailHost, args: SendersArgs) -> Result<SendersView, CommandError> {
    host.hit_contacts()?;
    let request = args.request;
    if request.senders.len() > MAX_SENDERS {
        return Err(CommandError::problem(
            "senders",
            "too_many",
            &format!("Ask about at most {MAX_SENDERS} senders."),
        ));
    }
    if request.senders.iter().any(|s| {
        s.address.chars().count() > MAX_SENDER_CHARS
            || s.name
                .as_ref()
                .is_some_and(|n| n.chars().count() > MAX_SENDER_CHARS)
    }) {
        return Err(CommandError::problem(
            "senders",
            "too_long",
            &format!("Use at most {MAX_SENDER_CHARS} characters per address and name."),
        ));
    }
    let found = host
        .mail()?
        .check_senders(
            request
                .senders
                .into_iter()
                .map(|s| SenderQuery {
                    address: s.address,
                    name: s.name,
                })
                .collect(),
        )
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(SendersView {
        senders: found.into_iter().map(sender_view).collect(),
    })
}

async fn recipients(host: &MailHost, args: RecipientsArgs) -> Result<RecipientsView, CommandError> {
    host.hit_contacts_recipients()?;
    let ids = super::contacts_write::ids_of(&args.request.ids, MAX_RECIPIENT_IDS)?
        .into_iter()
        .map(DavItemId)
        .collect();
    let found = host
        .mail()?
        .contact_recipients(ids)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(recipients_view(found))
}

async fn forget_recent(host: &MailHost, args: ForgetArgs) -> Result<ForgottenView, CommandError> {
    host.hit_contacts()?;
    let request = args.request;
    match (&request.address, request.all) {
        (Some(a), false) if !a.trim().is_empty() && a.chars().count() <= MAX_SENDER_CHARS => {}
        (None, true) => {}
        (Some(_), false) => {
            return Err(CommandError::problem(
                "address",
                "invalid",
                "Use an email address.",
            ))
        }
        _ => {
            return Err(CommandError::problem(
                "address",
                "required",
                "Give one address, or ask to forget all of them.",
            ))
        }
    }
    let forgotten = host
        .mail()?
        .forget_recent(request.address)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(ForgottenView { forgotten })
}
