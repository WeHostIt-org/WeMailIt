//! Contacts, round one: the routes under `/mail/address-books` and
//! `/mail/contacts`, and the contacts sync of an account, under
//! [`Access::Mail`](super::Access::Mail) like every mail route (see
//! [`super::mail`]: the signed-in person's own only, recovery and single
//! sign-on sessions refused, a Mailbox Login session sees only the accounts
//! at the IMAP server that checked it).
//!
//! # What is exposed
//!
//! Read-only address books found on each account's own mail host through
//! the DAV base, their contacts (a search index kept by the engine), one
//! contact's card as WeMailIt reads it (the photo, when there is a usable
//! one, as a `data:` URL of a sniffed PNG, JPEG, GIF or WebP, never SVG,
//! at most 1 MiB), address completion (contacts and Recently Written To),
//! the sender check of the message list, and forgetting Recently Written To.
//! Nothing here writes to an address book: the changes are in
//! [`super::contacts_write`].
//!
//! Every id (in the path or the body) is looked up within the person's own
//! accounts that the session sees: another person's contact, address book
//! or account, a missing one and a malformed id all give the same `404`.
//! Search, completion and the sender check carry their words in the JSON
//! body, never in the URL, and WeMailIt never logs them. Each request
//! counts towards a per-person rate limit first, before any id or the body
//! is looked at.
//!
//! All contact text comes from the mail server and is untrusted: clients show
//! it as text only. Phone numbers come with a `dial` form only when the
//! number is plain digits, and websites only when they are `http` or `https`
//! URLs with a host and no user name or password.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::time::Duration;

use axum::{body::Bytes, extract::Path, http::HeaderMap, Json};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::contacts::edit::{ContactFields, FieldEntry};
use wemailit_core::contacts::vcard::{
    Card, CardProblem, CardVersion, Label, LabelKind, PhotoProblem, Unreadable,
};
use wemailit_core::contacts::{
    AccountBooks, Completion, ContactCard, ContactList, ContactQuery, ContactShow, ContactSort,
    ContactSummary, ContactsOutcome, ContactsSync, ContactsSyncState, SenderMatch, SenderQuery,
    MAX_COMPLETIONS, MAX_CONTACTS_PAGE, MAX_QUERY_CHARS, MAX_QUERY_WORDS, MAX_RECIPIENT_IDS,
    MAX_SENDERS, MAX_SENDER_CHARS,
};
use wemailit_core::{AccountId, DavCollectionId, DavItemId};

use super::error::{ApiError, ApiResult, AppError};
use super::extract::{parse_json, require_json};
use super::mail::{mail_error, parse_id, MailAccess};

/// How long `POST /mail/accounts/{accountId}/contacts/sync` waits for the
/// sync before answering with where it stands (it goes on by itself; the
/// window asks `GET .../contacts/sync` for its progress).
pub const CONTACTS_SYNC_WAIT: Duration = Duration::from_secs(2);

/// Default page size of `POST /mail/contacts/query`.
pub const DEFAULT_CONTACTS_PAGE: u32 = 200;

/// Default number of suggestions per group of `POST /mail/contacts/complete`.
pub const DEFAULT_COMPLETIONS: u32 = 8;

/// Which rate limit a contacts request counts towards
/// ([`MailAccess::count_contacts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    /// `mail_contacts`.
    Read,
    /// `mail_contacts_complete`.
    Complete,
    /// `mail_contacts_sync`.
    Sync,
    /// `mail_contacts_write` ([`super::contacts_write`]).
    Write,
    /// `mail_contacts_recipients` (lists expanded into their members).
    Recipients,
    /// `mail_contacts_duplicates`: Find Duplicates over a whole account
    /// ([`super::contacts_merge`]).
    Duplicates,
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The address books of every account the session sees.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddressBooksView {
    /// One entry per mail account, in the order of `GET /mail/accounts`.
    pub accounts: Vec<AccountBooksView>,
}

/// The address books of one account.
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// Contacts stored (lists included).
    pub contacts: u32,
    /// When it was last brought up to date completely (Unix seconds).
    pub last_synced_at: Option<i64>,
}

/// Where a contacts sync stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// A contact list (a vCard of kind `group`, or SOGo's own list), not a
    /// person: changed with `PUT /mail/lists/{listId}`, never the contact
    /// editor.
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

/// A member of a list.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListMemberView {
    /// The member's contact id in the list's own address book; `null` for a
    /// plain address that is no contact ("Not In This Address Book"). A
    /// `mailto:` member is that contact when exactly one person of the book
    /// has the address.
    pub contact_id: Option<String>,
    /// The contact's name (show as text only). For a plain address: empty,
    /// or the name a SOGo list saved for a member whose card is gone or
    /// cannot be read.
    pub name: String,
    /// The address used: the contact's first one (a `mailto:` member: the
    /// list's address); `null` when the contact has none (it is left out
    /// when sending).
    pub address: Option<String>,
    /// The member's key in the list (opaque): name it in `remove` to take
    /// the member out (`PUT /mail/lists/{listId}`).
    pub key: Option<String>,
}

/// The members of a list, looked up in the list's own address book only.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListView {
    /// The members found and the plain addresses, in the list's order (at
    /// most 1,000).
    pub members: Vec<ListMemberView>,
    /// Members not found in the address book (their card was probably
    /// deleted, or the member is named by two cards there): left out.
    pub not_found: u32,
    /// Members that are lists themselves (or the list itself): not
    /// expanded, left out.
    pub nested: u32,
    /// Members past the first 1,000, not shown.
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CardEmailView {
    /// Label.
    pub label: LabelView,
    /// The address (it passed the same check as an address typed in a new
    /// message).
    pub address: String,
}

/// A phone number of a contact.
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// The version read (the server's `ETag`): send it back with a change
    /// (`PUT /mail/contacts/{contactId}`). `null` when the server gave none.
    pub revision: Option<String>,
    /// WeMailIt can change this card: its address book is writable and the
    /// card is safe to change line by line. For a list: Edit List can
    /// change it (`PUT /mail/lists/{listId}`).
    pub editable: bool,
    /// Why not: `read_only_book`, `unreadable`, `old_version`,
    /// `undecodable`, `no_version`, `too_large` (more lines than WeMailIt
    /// changes safely), `not_kept` (saved on the mail server but not
    /// stored here yet: it shows after the next sync) or `list` (a list:
    /// the contact editor never changes it).
    pub not_editable: Option<String>,
    /// What the editor starts from, read from the stored card (`null` when
    /// not editable). Send it unchanged as `base` with a change. Its note is
    /// the note as stored (not shortened), unless the note is locked.
    pub fields: Option<ContactFieldsView>,
    /// Fields the editor shows but must send back unchanged: `note` (longer
    /// than 10,000 characters, or with characters WeMailIt does not write),
    /// `given`, `family`, `additional`, `nickname`, `company`, `title`
    /// (longer than 1,000 characters).
    pub locked_fields: Vec<String>,
    /// A list's members (`null` for a person).
    pub list: Option<ListView>,
}

/// An email address or phone number of the editor's fields.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldEntryView {
    /// Its label (`custom` is `null` unless the kind is `custom`).
    pub label: LabelView,
    /// The address or number.
    pub value: String,
}

/// A postal address of the editor's fields.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddressEntryView {
    /// Its label.
    pub label: LabelView,
    /// Street lines (`\n` between them).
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

/// The contact editor's fields, in the shape of a change's `fields` and
/// `base`. Every text is the server's: show it as text only.
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// Website, or empty.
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecentAddressView {
    /// The address.
    pub address: String,
    /// The name it was written with.
    pub name: Option<String>,
    /// When (Unix seconds).
    pub last_sent_at: i64,
}

/// A list suggested by completion: picked, it becomes its members
/// (`POST /mail/contacts/recipients`).
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompletionView {
    /// Contacts, written to lately first.
    pub contacts: Vec<CompletionContactView>,
    /// Lists whose name has words starting with the words typed, by name.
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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

/// A recipient made from a contact or a list member.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecipientView {
    /// The name (show as text only; empty: none).
    pub name: String,
    /// The address.
    pub address: String,
}

/// Contacts and lists as recipients.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsView {
    /// Each person's first address and every member of each list, each
    /// address once, in the order asked (at most 1,000).
    pub recipients: Vec<RecipientView>,
    /// People or members left out because they have no email address.
    pub without_address: u32,
    /// List members left out because they were not found in the list's
    /// address book.
    pub not_found: u32,
    /// List members left out because they are lists themselves (never
    /// expanded).
    pub nested: u32,
    /// List members left out because their list has more than 1,000 (only
    /// the first 1,000 of a list are read).
    pub more: u32,
    /// Stopped early: 1,000 addresses reached, or 5,000 list members looked
    /// at in all; the contacts and lists after that point were left out.
    pub truncated: bool,
}

/// How many addresses were forgotten.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgottenView {
    /// Addresses removed from Recently Written To.
    pub forgotten: u32,
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// The order of a contacts list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContactSortName {
    /// By first name.
    #[default]
    FirstName,
    /// By last name.
    LastName,
}

/// Which cards a contacts list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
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

/// Contacts and lists to write to.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecipientsRequest {
    /// Contact and list ids, 1 to 500.
    pub ids: Vec<String>,
}

/// A contacts list or search.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactQueryRequest {
    /// People, lists or both (default `all`).
    #[serde(default)]
    pub show: ContactShowName,
    /// Words that must each start a word of the name, an email address or
    /// the company (case and accents ignored); empty or missing lists
    /// every contact. At most 200 characters and 10 words.
    #[serde(default)]
    pub q: String,
    /// Only this mail account's address books.
    pub account_id: Option<String>,
    /// Only this address book.
    pub book_id: Option<String>,
    /// The order (default `first_name`).
    #[serde(default)]
    pub sort: ContactSortName,
    /// Contacts to skip (default 0).
    #[serde(default)]
    pub offset: u32,
    /// Page size, 1 to 500 (default 200).
    pub limit: Option<u32>,
}

/// Address completion for typed text.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteRequest {
    /// What was typed (at most 200 characters and 10 words).
    pub q: String,
    /// Suggestions per group, 1 to 10 (default 8).
    pub limit: Option<u32>,
}

/// One sender to check.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SenderRequest {
    /// The address the message came from (at most 320 characters).
    pub address: String,
    /// The name the message gives (at most 320 characters).
    pub name: Option<String>,
}

/// The senders of a message list.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendersRequest {
    /// At most 200.
    pub senders: Vec<SenderRequest>,
}

/// What to forget from Recently Written To: one `address`, or `all`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetRecentRequest {
    /// The address to forget.
    pub address: Option<String>,
    /// Forget every address (of the accounts this sign-in opens).
    #[serde(default)]
    pub all: bool,
}

/// A path id or body id as an engine id; anything else is "not found".
pub(super) fn id_of(raw: &str) -> ApiResult<i64> {
    parse_id(raw)
}

fn too_long(field: &str, errors: &mut crate::settings::Errors) {
    errors.add(
        field,
        "too_long",
        format!("Use at most {MAX_QUERY_CHARS} characters and {MAX_QUERY_WORDS} words."),
    );
}

fn over_limits(text: &str) -> bool {
    text.chars().count() > MAX_QUERY_CHARS || text.split_whitespace().count() > MAX_QUERY_WORDS
}

/// A JSON object body read as `T`.
pub(super) fn json_body<T: serde::de::DeserializeOwned>(
    headers: &HeaderMap,
    body: &Bytes,
) -> ApiResult<T> {
    require_json(headers)?;
    // Only a JSON object: serde would also read a struct from an array.
    let _: serde_json::Map<String, serde_json::Value> = parse_json(body)?;
    parse_json(body)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The address books of every mail account this sign-in opens, with each
/// account's contacts sync. Nothing is asked of a mail server.
#[utoipa::path(
    get,
    path = "/mail/address-books",
    operation_id = "address_books",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The address books", body = AddressBooksView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn address_books(mail: MailAccess) -> ApiResult<Json<AddressBooksView>> {
    mail.count_contacts(Counted::Read)?;
    let list = mail
        .mail()
        .address_books()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(books_view(list)))
}

/// Starts a contacts sync of one account: finds its address books on the
/// account's own mail host and downloads them (read-only). Joins a sync of
/// the account that is running. Waits up to 2 seconds, then answers with
/// where it stands; it goes on by itself (ask `GET` for its progress).
/// How it ended (none found, sign-in refused, …) is in the answer, not an
/// error.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/contacts/sync",
    operation_id = "start_contacts_sync",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "Where the sync stands", body = ContactsSyncView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (20 contacts syncs in 5 minutes)", body = ApiError),
    )
)]
pub async fn start_sync(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<ContactsSyncView>> {
    mail.count_contacts(Counted::Sync)?;
    let id = AccountId(id_of(&account)?);
    let sync = mail
        .mail()
        .sync_contacts(id, CONTACTS_SYNC_WAIT)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ContactsSyncView::of(sync)))
}

/// Where the contacts sync of one account stands, and its contacts stored.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/contacts/sync",
    operation_id = "contacts_sync_status",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "Where the sync stands", body = ContactsSyncView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn sync_status(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<ContactsSyncView>> {
    mail.count_contacts(Counted::Read)?;
    let id = AccountId(id_of(&account)?);
    let sync = mail
        .mail()
        .contacts_sync(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ContactsSyncView::of(sync)))
}

/// A page of contacts (people, lists or both: `show`) of every account
/// this sign-in opens, of one account, or of one address book, matching the
/// search words. The words travel in the body, never in the URL. A `POST`
/// that changes nothing.
#[utoipa::path(
    post,
    path = "/mail/contacts/query",
    operation_id = "query_contacts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ContactQueryRequest,
    responses(
        (status = 200, description = "The contacts", body = ContactPageView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account or address book of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `q` over 200 characters or 10 words (`too_long`), or a `limit` outside 1 to 500", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn query(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<ContactPageView>> {
    mail.count_contacts(Counted::Read)?;
    let request: ContactQueryRequest = json_body(&headers, &body)?;
    let account = request
        .account_id
        .as_deref()
        .map(id_of)
        .transpose()?
        .map(AccountId);
    let book = request
        .book_id
        .as_deref()
        .map(id_of)
        .transpose()?
        .map(DavCollectionId);
    let limit = request.limit.unwrap_or(DEFAULT_CONTACTS_PAGE);
    let mut e = crate::settings::Errors::default();
    if over_limits(&request.q) {
        too_long("q", &mut e);
    }
    if limit == 0 || limit > MAX_CONTACTS_PAGE {
        e.add(
            "limit",
            "invalid",
            format!("Use a whole number from 1 to {MAX_CONTACTS_PAGE}."),
        );
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    let page = mail
        .mail()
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
    Ok(Json(ContactPageView {
        items: page.items.into_iter().map(summary_view).collect(),
        total: page.total,
        offset: page.offset,
        limit,
    }))
}

/// One contact, with its card as WeMailIt reads it (the photo embedded as a
/// `data:` URL when there is a usable one).
#[utoipa::path(
    get,
    path = "/mail/contacts/{contactId}",
    operation_id = "contact",
    tag = "mail",
    security(("session" = [])),
    params(("contactId" = String, Path, description = "Contact id")),
    responses(
        (status = 200, description = "The contact", body = ContactView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn contact(
    mail: MailAccess,
    Path(contact): Path<String>,
) -> ApiResult<Json<ContactView>> {
    mail.count_contacts(Counted::Read)?;
    let id = DavItemId(id_of(&contact)?);
    let card = mail.mail().contact(id).await.map_err(|e| mail_error(&e))?;
    Ok(Json(contact_view(card)))
}

/// Address completion for To, Cc and Bcc: contacts and Recently Written To
/// whose words start with the words typed. A `POST` that changes nothing.
#[utoipa::path(
    post,
    path = "/mail/contacts/complete",
    operation_id = "complete_addresses",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = CompleteRequest,
    responses(
        (status = 200, description = "Suggestions", body = CompletionView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `q` over 200 characters or 10 words (`too_long`), or a `limit` outside 1 to 10", body = ApiError),
        (status = 429, description = "`rate_limited` (300 completions a minute)", body = ApiError),
    )
)]
pub async fn complete(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<CompletionView>> {
    mail.count_contacts(Counted::Complete)?;
    let request: CompleteRequest = json_body(&headers, &body)?;
    let limit = request.limit.unwrap_or(DEFAULT_COMPLETIONS);
    let mut e = crate::settings::Errors::default();
    if over_limits(&request.q) {
        too_long("q", &mut e);
    }
    let max = u32::try_from(MAX_COMPLETIONS).unwrap_or(u32::MAX);
    if limit == 0 || limit > max {
        e.add(
            "limit",
            "invalid",
            format!("Use a whole number from 1 to {MAX_COMPLETIONS}."),
        );
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    if request.q.trim().is_empty() {
        return Ok(Json(completion_view(Completion::default())));
    }
    let found = mail
        .mail()
        .complete_addresses(request.q, limit)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(completion_view(found)))
}

/// Contacts and lists as recipients of a new message (New Message To List,
/// a list picked in To, Cc or Bcc, or several contacts chosen): each
/// person's first address and every member of each list (looked up in the
/// list's own address book only), each address once, at most 1,000. The
/// ids travel in the body. A `POST` that changes nothing. Every id is
/// looked up first: one that is not yours answers `404` and nothing else.
#[utoipa::path(
    post,
    path = "/mail/contacts/recipients",
    operation_id = "contact_recipients",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = RecipientsRequest,
    responses(
        (status = 200, description = "The recipients", body = RecipientsView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: a contact or list is not yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: no ids (`required`) or more than 500 (`too_many`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 recipients requests a minute)", body = ApiError),
        (status = 504, description = "`mail_server_timeout`: looking up the members took longer than 3 seconds", body = ApiError),
    )
)]
pub async fn recipients(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<RecipientsView>> {
    mail.count_contacts(Counted::Recipients)?;
    let request: RecipientsRequest = json_body(&headers, &body)?;
    let ids = super::contacts_write::ids_of(&request.ids, MAX_RECIPIENT_IDS)?
        .into_iter()
        .map(DavItemId)
        .collect();
    let found = mail
        .mail()
        .contact_recipients(ids)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(RecipientsView {
        recipients: found
            .recipients
            .into_iter()
            .map(|r| RecipientView {
                name: r.name,
                address: r.address,
            })
            .collect(),
        without_address: found.without_address,
        not_found: found.not_found,
        nested: found.nested,
        more: found.more,
        truncated: found.truncated,
    }))
}

/// The sender check of a message list: for each sender, the contact saved
/// with the address, or a contact whose name the sender gives from another
/// address. The addresses travel in the body. A `POST` that changes
/// nothing; passive when it carries `X-Passive-Request: 1` (a list loaded
/// again after a sync by itself).
#[utoipa::path(
    post,
    path = "/mail/contacts/senders",
    operation_id = "check_senders",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SendersRequest,
    responses(
        (status = 200, description = "One entry per sender", body = SendersView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: more than 200 senders (`senders`, `too_many`), or an address or name over 320 characters (`too_long`)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn senders(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<SendersView>> {
    mail.count_contacts(Counted::Read)?;
    let request: SendersRequest = json_body(&headers, &body)?;
    let mut e = crate::settings::Errors::default();
    if request.senders.len() > MAX_SENDERS {
        e.add(
            "senders",
            "too_many",
            format!("Ask about at most {MAX_SENDERS} senders."),
        );
    } else if request.senders.iter().any(|s| {
        s.address.chars().count() > MAX_SENDER_CHARS
            || s.name
                .as_ref()
                .is_some_and(|n| n.chars().count() > MAX_SENDER_CHARS)
    }) {
        e.add(
            "senders",
            "too_long",
            format!("Use at most {MAX_SENDER_CHARS} characters per address and name."),
        );
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    let found = mail
        .mail()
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
    Ok(Json(SendersView {
        senders: found.into_iter().map(sender_view).collect(),
    }))
}

/// Forgets one address, or every address, from Recently Written To (of the
/// accounts this sign-in opens). Contacts are not changed.
#[utoipa::path(
    post,
    path = "/mail/contacts/recent/forget",
    operation_id = "forget_recent",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ForgetRecentRequest,
    responses(
        (status = 200, description = "Forgotten", body = ForgottenView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: neither or both of `address` and `all`, or an empty address or one over 320 characters", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn forget_recent(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<ForgottenView>> {
    mail.count_contacts(Counted::Read)?;
    let request: ForgetRecentRequest = json_body(&headers, &body)?;
    let mut e = crate::settings::Errors::default();
    match (&request.address, request.all) {
        (Some(a), false) if !a.trim().is_empty() && a.chars().count() <= MAX_SENDER_CHARS => {}
        (None, true) => {}
        (Some(_), false) => e.add("address", "invalid", "Use an email address."),
        _ => e.add(
            "address",
            "required",
            "Give one address, or ask to forget all of them.",
        ),
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    let forgotten = mail
        .mail()
        .forget_recent(request.address)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ForgottenView { forgotten }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_are_the_snake_case_names() {
        assert_eq!(
            wire_name(&wemailit_core::DavUnavailable::NotHttps),
            "not_https"
        );
        assert_eq!(
            wire_name(&wemailit_core::DavStorageLimit::Account),
            "account"
        );
        assert_eq!(
            wire_name(&wemailit_core::DavTriedReason::RedirectRefused),
            "redirect_refused"
        );
    }

    #[test]
    fn query_limits_count_characters_and_words() {
        assert!(!over_limits(&"a".repeat(MAX_QUERY_CHARS)));
        assert!(over_limits(&"a".repeat(MAX_QUERY_CHARS + 1)));
        assert!(over_limits(&"a ".repeat(MAX_QUERY_WORDS + 1)));
        assert!(!over_limits(&"a ".repeat(MAX_QUERY_WORDS)));
    }

    #[test]
    fn an_idle_sync_view_has_no_outcome() {
        let view = ContactsSyncView::of(ContactsSync {
            state: ContactsSyncState::Idle,
            contacts: 3,
            last_synced_at: Some(1_700_000_000),
            background: false,
        });
        assert_eq!(view.state, ContactsSyncStateName::Idle);
        assert_eq!(view.outcome, None);
        assert_eq!(view.contacts, 3);
        assert!(!view.running && !view.background);
        assert_eq!(view.last_synced_at, Some(1_700_000_000));
    }
}
