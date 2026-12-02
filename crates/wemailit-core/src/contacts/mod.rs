//! Contacts (`design/mockups/contacts.html`). Round one ("Read And
//! Complete"): address books found and synced through the DAV base
//! ([`crate::dav`]), their cards read with [`vcard`], a search index in the
//! store, address completion, Recently Written To and the sender check of
//! the message list. Round two ("Add And Edit"): new, changed, copied and
//! deleted contacts written line by line ([`edit`]) to writable books only,
//! Recently Deleted and export (`engine/contacts_write.rs`). Round three
//! ("Lists"): lists shown and used as recipients, read-only.
//!
//! - **Owner-scoped.** Every query joins the account on the owner and keeps
//!   to the accounts the handle sees ([`crate::OwnerHandle::restricted_to_imap`]);
//!   another owner's contact or address book is "not found", exactly like a
//!   missing one.
//! - **The index** (store migration 9) is written in the same transaction
//!   as each item ([`crate::store`]), so it never differs from the stored
//!   cards; it holds the display name, sort keys, the first email address,
//!   the company, the folded name words, a folded search text (whole words,
//!   each once, at most [`MAX_SEARCH_TEXT_BYTES`]) and up to
//!   [`MAX_INDEXED_ADDRESSES`] email addresses with their label and own
//!   search words, so completion and the sender check never read a stored
//!   card. Its bytes count toward the DAV storage caps.
//! - **Lists** (round three, read-only; migration 15): a card of kind
//!   `group` (`KIND:group` with `MEMBER`, or Apple's
//!   `X-ADDRESSBOOKSERVER-KIND:group` with `X-ADDRESSBOOKSERVER-MEMBER`)
//!   is listed among the contacts and offered by completion; its members
//!   (`contact_members`, at most [`vcard::MAX_MEMBERS`]) are looked up by
//!   `UID` ([`vcard::uid_key`]) in the list's own address book only, never
//!   another; a `mailto:` member is a plain address. The sender check and
//!   the look-alike check use people only.
//! - **Writing lists** (round four, [`lists`]; `engine/contacts_lists.rs`):
//!   new lists, renamed, members added and removed line by line, Undo of a
//!   change for a short while (store migration 23), Copy List To My
//!   Contacts, and Delete List to Recently Deleted like a contact. The
//!   contact editor still never changes a list ([`edit::NotEditable::List`]).
//! - **Folding** ([`fold`]): NFKC (full-width and compatibility forms
//!   become plain ones), lower case, NFD with every combining mark,
//!   format character and hidden character dropped (so accents go in every
//!   script), a few Latin letters without a decomposition mapped to their
//!   base letter, white space made single spaces. The cases shared with the
//!   web client are `contacts/fold_vectors.json`. Name matching for the
//!   look-alike check also drops the spaces ([`name_key`]); addresses are
//!   compared by [`address_key`] (ASCII lower case only).
//! - **Recently Written To**: the addresses a message was accepted for, per
//!   account and tied to the account's mail host (deleted when it
//!   changes), at most [`MAX_RECENT`] per account, the oldest dropped.
//! - **Background**: background sync runs the contacts sync of an account
//!   after its mail sync, when due ([`CONTACTS_BACKGROUND_INTERVAL`],
//!   [`CONTACTS_BACKGROUND_RETRY`] after a failure).

pub mod edit;
pub mod lists;
pub mod merge;
pub mod vcard;

#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod tests;

use serde::Serialize;

use crate::dav::{DavStorageLimit, DavTried, DavUnavailable};
use crate::error::MailError;
use crate::model::{AccountId, DavCollectionId, DavItemId};
use vcard::{Card, CardKind, Label, ReadCard, Unreadable};

/// Most Recently Written To addresses kept per account.
pub const MAX_RECENT: usize = 500;
/// Most contacts in one page of [`crate::OwnerHandle::contacts`].
pub const MAX_CONTACTS_PAGE: u32 = 500;
/// Most characters of a contacts search or a completion.
pub const MAX_QUERY_CHARS: usize = 200;
/// Most words of a contacts search or a completion.
pub const MAX_QUERY_WORDS: usize = 10;
/// Most suggestions per group in a completion.
pub const MAX_COMPLETIONS: usize = 10;
/// Most senders in one [`crate::OwnerHandle::check_senders`].
pub const MAX_SENDERS: usize = 200;
/// Most characters of a sender's address or name to check.
pub const MAX_SENDER_CHARS: usize = 320;
/// Most saved addresses of a contact named in a look-alike warning.
pub const MAX_CLASH_ADDRESSES: usize = 5;

/// An address book of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddressBook {
    /// Its id (a DAV collection).
    pub id: DavCollectionId,
    /// The account it belongs to.
    pub account: AccountId,
    /// Its name on the server (cleaned), or empty.
    pub name: String,
    /// The server does not let this account change it.
    pub read_only: bool,
    /// The account's own default address book, told from its address on the
    /// server (see [`is_personal_href`]), never from its name. At most one
    /// per account (the first such book found); `false` when it cannot be
    /// told.
    pub personal: bool,
    /// Contacts (lists included) stored now.
    pub contacts: u32,
    /// When it was last brought up to date completely (Unix seconds).
    pub last_synced_at: Option<i64>,
}

/// Whether the address book at `href` is the account's own default one:
/// it sits directly in its address-book home (`home`, the principal's
/// `addressbook-home-set` it was found in) under the path segment
/// `personal`, the default address book `SOGo` makes for every user
/// (`/SOGo/dav/<user>/Contacts/personal/`). Books shared by others or
/// subscribed to have other segments (`<owner>_<name>` and the like), so they
/// never match. Exact and case-sensitive, compared on the cleaned path keys.
#[must_use]
pub fn is_personal_href(href: &str, home: &str) -> bool {
    let key = crate::dav::path_key(href);
    let home_key = crate::dav::path_key(home);
    let home_key = home_key.trim_end_matches('/');
    let Some(rest) = key.strip_prefix(home_key) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('/') else {
        return false;
    };
    rest.trim_end_matches('/') == "personal"
}

/// The address books of one account, with its contacts sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountBooks {
    /// The account.
    pub account: AccountId,
    /// Its address books, in the order found.
    pub books: Vec<AddressBook>,
    /// The contacts sync of the account.
    pub sync: ContactsSync,
}

/// How a contacts sync of an account ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ContactsOutcome {
    /// The address books were found and synced.
    Synced {
        /// How many address books.
        books: u32,
        /// Whether every book is completely up to date.
        complete: bool,
    },
    /// No contacts service was found on the account's mail host.
    NoneFound {
        /// The addresses tried and why each did not do.
        tried: Vec<DavTried>,
    },
    /// The service refused the saved mail password.
    SignInRefused,
    /// The service could not be used.
    Unavailable {
        /// Why.
        reason: DavUnavailable,
    },
    /// A storage limit was reached; what was stored is kept.
    TooLargeToKeep {
        /// Which limit.
        limit: DavStorageLimit,
    },
    /// Another error (no saved password, busy, the store).
    Failed {
        /// The client-safe error.
        error: MailError,
    },
}

/// Where a contacts sync stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ContactsSyncState {
    /// None since the engine started.
    Idle,
    /// Running.
    Running {
        /// When it started (Unix seconds).
        started_at: i64,
        /// Finding the address books (`true`), or downloading them.
        finding: bool,
        /// Address books done so far.
        books_done: u32,
        /// Address books found (0 while finding).
        books_total: u32,
    },
    /// Ended.
    Finished {
        /// When it ended (Unix seconds).
        at: i64,
        /// How.
        outcome: ContactsOutcome,
    },
}

/// The contacts sync of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactsSync {
    /// Where it stands.
    pub state: ContactsSyncState,
    /// Contacts of the account stored now (lists included).
    pub contacts: u32,
    /// When the account's contacts were last brought up to date (Unix
    /// seconds): the latest completed sync of its shown address books on
    /// its current mail host. Kept in the store, so it survives a restart.
    pub last_synced_at: Option<i64>,
    /// The running sync was started by background sync (not asked for).
    pub background: bool,
}

impl ContactsSync {
    /// Whether a contacts sync of the account runs now.
    pub fn running(&self) -> bool {
        matches!(self.state, ContactsSyncState::Running { .. })
    }
}

/// What a background contacts sync of an account did
/// ([`crate::OwnerHandle::sync_contacts_in_background`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactsBackground {
    /// It ran, and ended so.
    Ran(ContactsOutcome),
    /// Not due yet: the last one ended less than its wait ago
    /// ([`CONTACTS_BACKGROUND_INTERVAL`] after a sync,
    /// [`CONTACTS_BACKGROUND_RETRY`] after anything else).
    NotDue,
    /// Another contacts sync of the account or the owner runs: not started.
    Busy,
}

/// The least wait between two background contacts syncs of an account
/// after one that synced: 15 minutes (each runs after a background mail
/// sync of the account, so never more often than those).
pub const CONTACTS_BACKGROUND_INTERVAL: std::time::Duration = std::time::Duration::from_mins(15);

/// The least wait before a background contacts sync of an account tries
/// again after one that did not sync (no contacts service found, the sign-in
/// refused, the service unavailable, a storage limit, another error): one
/// hour. A refused sign-in never marks or deletes the saved password.
pub const CONTACTS_BACKGROUND_RETRY: std::time::Duration = std::time::Duration::from_hours(1);

/// The order of a contacts listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactSort {
    /// By first name (then last name, then company).
    #[default]
    FirstName,
    /// By last name (then first name, then company).
    LastName,
}

/// Which cards a contacts listing shows (the Show filter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactShow {
    /// People and lists.
    #[default]
    All,
    /// People (and organisations) only.
    People,
    /// Lists only.
    Lists,
}

/// A contacts listing or search.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContactQuery {
    /// Only this account's address books.
    pub account: Option<AccountId>,
    /// Only this address book.
    pub book: Option<DavCollectionId>,
    /// People, lists or both.
    pub show: ContactShow,
    /// Words that must each start a word of the name, an email address or
    /// the company (case and accents ignored); empty lists everything.
    pub text: String,
    /// The order.
    pub sort: ContactSort,
    /// The page ([`MAX_CONTACTS_PAGE`] at most).
    pub offset: u32,
    /// The page size.
    pub limit: u32,
}

/// A contact as a listing shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactSummary {
    /// Its id (the stored card).
    pub id: DavItemId,
    /// Its address book.
    pub book: DavCollectionId,
    /// Its account.
    pub account: AccountId,
    /// The name to show (empty: none).
    pub name: String,
    /// The name as listed in this order ("Okafor, Mira" by last name).
    pub listed_name: String,
    /// The letter heading it is under (`A`–`Z`, or `#`).
    pub letter: String,
    /// The first email address.
    pub email: Option<String>,
    /// The company.
    pub company: String,
    /// Whether its address book is read-only.
    pub read_only: bool,
    /// A list (`KIND:group`), not a person.
    pub list: bool,
    /// A list's members (0 for a person).
    pub members: u32,
}

/// A member of a list as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListMember {
    /// The member's contact in the list's own address book; `None` for a
    /// plain address that is no card ("Not In This Address Book").
    pub contact: Option<DavItemId>,
    /// The contact's name (empty for a plain address, or a card without one).
    pub name: String,
    /// The first email address; `None` when the contact has none (left out
    /// when sending).
    pub address: Option<String>,
    /// The member's key in the list's card ([`vcard::CardMember::key`]): a
    /// change of the list names a member to remove by it.
    pub key: Option<String>,
}

/// A list of a contact's address book, and whether the contact is in it
/// ([`crate::OwnerHandle::contact_lists`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListMembership {
    /// The list.
    pub list: ContactSummary,
    /// The contact's member key in it, when the contact is a member.
    pub key: Option<String>,
}

/// What saving a list (new, changed, copied, or a change undone) ended
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSave {
    /// As for a contact.
    pub write: ContactWrite,
    /// A saved change that can be undone for a short while
    /// ([`lists::LIST_UNDO_SECS`]): [`crate::OwnerHandle::undo_list_change`].
    pub undo: Option<i64>,
}

/// The members of a list, looked up in the list's own address book only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContactList {
    /// The members found, and plain addresses, in the card's order.
    pub members: Vec<ListMember>,
    /// Members that could not be found in the address book (their card was
    /// probably deleted, the `UID` names more than one card there, or the
    /// member is not an address WeMailIt uses).
    pub not_found: u32,
    /// Members that are lists themselves (or the list itself): never
    /// expanded, left out when sending.
    pub nested: u32,
    /// Members past [`vcard::MAX_MEMBERS`], not read.
    pub more: u32,
}

/// Most contacts and lists of one [`crate::OwnerHandle::contact_recipients`].
pub const MAX_RECIPIENT_IDS: usize = 500;
/// Most addresses one [`crate::OwnerHandle::contact_recipients`] answers.
pub const MAX_RECIPIENTS: usize = 1_000;
/// Most list member rows one [`crate::OwnerHandle::contact_recipients`]
/// looks at, over all its lists (members found or not): past it the request
/// stops ([`Recipients::truncated`]).
pub const MAX_RECIPIENT_MEMBER_ROWS: u32 = 5_000;
/// How long one [`crate::OwnerHandle::contact_recipients`] may read the
/// store.
pub const RECIPIENTS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// A recipient made from a contact or a list member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    /// The name (empty: none).
    pub name: String,
    /// The address.
    pub address: String,
}

/// Contacts and lists as recipients: one address per person (the first),
/// every member of a list, each address once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recipients {
    /// The addresses, in the order asked (a list's in its order).
    pub recipients: Vec<Recipient>,
    /// People (or list members) left out: no email address.
    pub without_address: u32,
    /// List members left out: not found in the list's address book.
    pub not_found: u32,
    /// List members left out: lists themselves (never expanded).
    pub nested: u32,
    /// List members left out: past the [`vcard::MAX_MEMBERS`] read of their
    /// list.
    pub more: u32,
    /// Stopped early: [`MAX_RECIPIENTS`] addresses reached, or
    /// [`MAX_RECIPIENT_MEMBER_ROWS`] list members looked at; the ids after
    /// that point (and the rest of that list) were left out.
    pub truncated: bool,
}

/// A page of contacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContactPage {
    /// The contacts.
    pub items: Vec<ContactSummary>,
    /// How many match in all.
    pub total: u32,
    /// The offset of the first.
    pub offset: u32,
}

/// One contact, with what WeMailIt reads of its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactCard {
    /// As listed.
    pub summary: ContactSummary,
    /// The name of its address book.
    pub book_name: String,
    /// The card read, with its photo checked, or why it cannot be read.
    pub card: Result<Box<Card>, Unreadable>,
    /// The version stored (its `ETag`): a change is made against it.
    pub revision: Option<String>,
    /// Whether WeMailIt changes this card, or why not.
    pub editable: Result<(), edit::NotEditable>,
    /// What the editor starts from (when it is editable): the fields as
    /// stored, and those it does not change.
    pub fields: Option<edit::EditorFields>,
    /// A list's members (`None` for a person).
    pub list: Option<ContactList>,
}

/// What saving a contact (new, changed, copied or restored) ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // one per request
pub enum ContactWrite {
    /// Saved on the server; `kept` is false when it could not be stored
    /// here (storage caps): the next sync shows it. The contact as stored
    /// now, or, when not kept, as written (not editable: `NotKept`; its id
    /// is `0` for a new or copied contact).
    Saved {
        /// The contact.
        contact: ContactCard,
        /// Kept here.
        kept: bool,
        /// Its account (for the audit log).
        account: AccountId,
        /// Its address book.
        book: DavCollectionId,
    },
    /// Changed on the server since the version given (or the fields the
    /// change started from are not the stored card's): nothing was written.
    /// The newer version as stored now (`None` when it could not be read).
    Changed {
        /// The contact.
        contact: Option<ContactCard>,
        /// The change asked applied onto the newer version
        /// ([`edit::merge`]), for an update of an editable contact.
        merged: Option<edit::ContactFields>,
    },
    /// The card, or its address book, is no longer on the server.
    Gone,
    /// The fields need fixing (nothing was asked of the server).
    Invalid(Vec<edit::FieldProblem>),
}

/// How deleting one contact ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// Deleted on the server; a copy is under Recently Deleted.
    Deleted {
        /// The copy (for Restore).
        copy: i64,
    },
    /// Changed on the server since it was read: not deleted (the newer
    /// version is stored now; no copy kept).
    Changed,
    /// Already gone from the server (removed here too); the copy taken just
    /// before is kept, if it could be.
    Gone {
        /// The copy (for Restore).
        copy: Option<i64>,
    },
    /// The server could not be reached, refused the sign-in or did not
    /// answer: the delete may have happened, so the copy taken just before
    /// is kept (if one was).
    Unavailable {
        /// The copy (for Restore).
        copy: Option<i64>,
    },
    /// Not tried: the server failed before it.
    NotTried,
    /// Not deleted: a copy could not be kept under Recently Deleted (its
    /// limits; copies of the same request are never dropped for room).
    CopyNotKept,
}

/// One contact of a delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteResult {
    /// The contact.
    pub id: DavItemId,
    /// Its account.
    pub account: AccountId,
    /// How it ended.
    pub outcome: DeleteOutcome,
    /// A list (its members were not deleted).
    pub list: bool,
}

/// How restoring one deleted contact ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// Put back on the server (the contact as stored now, if kept).
    Restored {
        /// The contact's id here, if kept.
        contact: Option<DavItemId>,
    },
    /// Something is at its address on the server already (the copy stays).
    Exists,
    /// Its address book is gone, or read-only now (the copy stays).
    BookGone,
    /// The server could not be reached or refused the sign-in.
    Unavailable,
    /// Not tried: the server failed before it.
    NotTried,
}

/// One copy of a restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    /// The copy.
    pub id: i64,
    /// Its account.
    pub account: AccountId,
    /// Its address book.
    pub book: DavCollectionId,
    /// How it ended.
    pub outcome: RestoreOutcome,
}

/// A contact under Recently Deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedContact {
    /// The copy.
    pub id: i64,
    /// The name it was listed with.
    pub name: String,
    /// Its first email address.
    pub email: Option<String>,
    /// The address book it was in.
    pub book: DavCollectionId,
    /// That book's name.
    pub book_name: String,
    /// Its account.
    pub account: AccountId,
    /// When it was deleted (Unix seconds).
    pub deleted_at: i64,
    /// A list, not a person.
    pub list: bool,
    /// Part of a merge ([`crate::OwnerHandle::undo_merge`]).
    pub merge: Option<MergeMark>,
}

/// How a copy under Recently Deleted belongs to a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeMark {
    /// The merge.
    pub merge: i64,
    /// The kept contact as it was before the merge (offered as Undo Merge
    /// only: the contact itself is still there); otherwise a contact merged
    /// away (Restore or Undo Merge).
    pub kept: bool,
    /// A step of the merge is not done (it stopped, or its answer was
    /// lost): Try Again is offered beside Undo Merge (review L1).
    pub unfinished: bool,
}

/// What to export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportTarget {
    /// These contacts (at most [`MAX_EXPORT`]).
    Contacts(Vec<DavItemId>),
    /// Every contact of this address book.
    Book(DavCollectionId),
}

/// An export: the stored card texts one after another, byte for byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactsExport {
    /// A file name without `.vcf` ([`export_file_stem`]): the contact's or
    /// book's name, or "contacts".
    pub name: String,
    /// The vCard file.
    pub vcard: String,
    /// Cards in it.
    pub count: u32,
    /// Stored cards left out because they are not UTF-8 text, or are SOGo
    /// lists (`BEGIN:VLIST`: not a vCard).
    pub skipped: u32,
}

/// The file name (without `.vcf`) of an export named `name`: the app's
/// rule for names offered for saving ([`crate::file_name::safe_filename`]),
/// "contacts" when nothing usable is left. The server and the desktop app
/// both use it; a client adds `.vcf`.
pub fn export_file_stem(name: &str) -> String {
    let file = crate::file_name::safe_filename(Some(&format!("{}.vcf", name.trim())));
    match file.strip_suffix(".vcf") {
        Some(stem)
            if !stem
                .trim_matches(|c: char| c == '_' || c == '.')
                .trim()
                .is_empty() =>
        {
            stem.to_owned()
        }
        _ => "contacts".to_owned(),
    }
}

/// Most contacts of one delete or restore.
pub const MAX_DELETE: usize = 100;
/// Most contacts named in one export.
pub const MAX_EXPORT: usize = 500;
/// Most bytes of card text of one export.
pub const MAX_EXPORT_BYTES: usize = 8 * 1024 * 1024;
/// How long a deleted contact's copy is kept (seconds).
pub const DELETED_KEEP_SECS: i64 = 30 * 24 * 60 * 60;
/// Most copies kept per account (the oldest dropped).
pub const MAX_DELETED_PER_ACCOUNT: i64 = 1_000;
/// Most bytes of copies kept per account (the oldest dropped).
pub const MAX_DELETED_BYTES_PER_ACCOUNT: i64 = 64 * 1024 * 1024;

/// A contact's address offered by completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompletionContact {
    /// The contact.
    pub contact: DavItemId,
    /// Its name.
    pub name: String,
    /// The address (each address of a contact is its own suggestion).
    pub address: String,
    /// The address's label, shown when the contact has several.
    pub label: Option<Label>,
    /// Its address book's name.
    pub book_name: String,
    /// When a message was last sent to the address (Unix seconds).
    pub last_sent_at: Option<i64>,
}

/// An address a message was sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecentAddress {
    /// The address.
    pub address: String,
    /// The name it was written with, if any.
    pub name: Option<String>,
    /// When (Unix seconds).
    pub last_sent_at: i64,
}

/// A list offered by completion (picked, it becomes its members).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompletionList {
    /// The list.
    pub contact: DavItemId,
    /// Its name.
    pub name: String,
    /// How many members it has.
    pub members: u32,
    /// Its address book's name.
    pub book_name: String,
}

/// What completion suggests for typed text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Completion {
    /// Contacts (written to lately first).
    pub contacts: Vec<CompletionContact>,
    /// Lists whose name has words starting with the words typed, by name.
    pub lists: Vec<CompletionList>,
    /// Recently Written To that are not contacts.
    pub recent: Vec<RecentAddress>,
}

/// A sender to check against the contacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderQuery {
    /// The address the message came from.
    pub address: String,
    /// The name the message gives.
    pub name: Option<String>,
}

/// A contact whose name a sender gives from another address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NameClash {
    /// The contact.
    pub contact: DavItemId,
    /// Its saved name.
    pub name: String,
    /// Its saved addresses (at most [`MAX_CLASH_ADDRESSES`]).
    pub addresses: Vec<String>,
}

/// The saved contact of a sender's address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedSender {
    /// The contact.
    pub contact: DavItemId,
    /// Its saved name.
    pub name: String,
    /// Its address book's name.
    pub book_name: String,
    /// Its address book is read-only for the account (a shared book): the
    /// name was saved by someone else. The person's own writable books are
    /// preferred when the address is saved in several.
    pub read_only: bool,
}

/// What the contacts say about a sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SenderMatch {
    /// The address checked.
    pub address: String,
    /// The contact saved with this address.
    pub saved: Option<SavedSender>,
    /// When the address is not saved: a contact whose name equals the name
    /// given (case, spaces and accents ignored).
    pub name_clash: Option<NameClash>,
}

/// The Latin letters a lower-case letter folds to when canonical
/// decomposition (NFD) does not split it into a base letter and marks.
fn base_letters(c: char) -> Option<&'static str> {
    Some(match c {
        'æ' => "ae",
        'ð' | 'đ' => "d",
        'ø' => "o",
        'þ' => "th",
        'ß' => "ss",
        'ı' => "i",
        'ĳ' => "ij",
        'ĸ' => "k",
        'ŀ' | 'ł' => "l",
        'ŉ' | 'ŋ' => "n",
        'œ' => "oe",
        'ſ' => "s",
        'ŧ' => "t",
        'ħ' => "h",
        _ => return None,
    })
}

/// Whether [`fold`] drops `c`: the hidden characters every text loses
/// ([`vcard::is_hidden_char`]: controls, format characters, tag characters,
/// variation selectors, blank-rendering letters), and every combining mark
/// (general category Mn and Me, so accents of any alphabet go after NFD).
fn dropped_in_fold(c: char) -> bool {
    use icu_properties::props::GeneralCategory as Gc;
    vcard::is_hidden_char(c)
        || matches!(
            icu_properties::CodePointMapData::<Gc>::new().get(c),
            Gc::NonspacingMark | Gc::EnclosingMark | Gc::Format
        )
}

/// `text` folded for searching and matching, in this order: NFKC (so
/// fullwidth and other compatibility forms become their plain letters),
/// lower case, NFD, then every combining mark, format, control, tag,
/// variation selector and blank-rendering character dropped
/// ([`dropped_in_fold`]), the few Latin letters NFD does not split replaced
/// ([`base_letters`]: "ß" → "ss", "ø" → "o"), white space made single
/// spaces, trimmed. The test vectors (`fold_vectors.json`) are shared with
/// the web client's fold.
pub fn fold(text: &str) -> String {
    let compatible = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    let lower = compatible.to_lowercase();
    let split = icu_normalizer::DecomposingNormalizer::new_nfd().normalize(&lower);
    let mut out = String::with_capacity(split.len());
    let mut space = false;
    for c in split.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if dropped_in_fold(c) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        match base_letters(c) {
            Some(base) => out.push_str(base),
            None => out.push(c),
        }
    }
    out
}

/// The key two names are compared by: [`fold`] without any space, cut to the
/// longest indexed text the store keeps (2000 bytes, at a character boundary),
/// so PostgreSQL can always index it. Both the saved side and the compared
/// side are cut alike.
pub fn name_key(text: &str) -> String {
    let key: String = fold(text).chars().filter(|c| *c != ' ').collect();
    crate::search::cut_at(&key, crate::store::MAX_INDEXED_TEXT_BYTES).to_string()
}

/// The key two addresses are compared by: trimmed, ASCII letters made lower
/// case and nothing else changed. A look-alike (a Kelvin sign, a Cyrillic
/// letter, a hidden character) never folds into a saved address, so such a
/// sender never gets a saved contact's name ([`crate::OwnerHandle::check_senders`]
/// also refuses any address with a hidden character).
pub fn address_key(address: &str) -> String {
    address.trim().to_ascii_lowercase()
}

/// The characters that also end a word in an email address (and in a
/// search word): `@ . _ - +`.
fn is_word_separator(c: char) -> bool {
    matches!(c, ' ' | '@' | '.' | '_' | '-' | '+')
}

/// The words of `text` once folded ([`fold`]), split at spaces and at
/// `@ . _ - +`, empty ones left out.
fn fold_tokens(text: &str) -> Vec<String> {
    fold(text)
        .split(is_word_separator)
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The name a card is shown with: `FN`, else given and family name, else
/// the company, else the first email address; empty when it has none.
pub fn display_name(card: &Card) -> String {
    if !card.formatted_name.is_empty() {
        return card.formatted_name.clone();
    }
    let joined = [card.name.given.as_str(), card.name.family.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if !joined.is_empty() {
        return joined;
    }
    if !card.company.is_empty() {
        return card.company.clone();
    }
    card.emails.first().map_or_default(|e| e.address.clone())
}

/// The name an address book is shown with: its display name from the
/// server (cleaned), else the last segment of its path (percent-decoded
/// when that is UTF-8), else empty.
pub fn book_name(display_name: Option<&str>, href: &str) -> String {
    if let Some(name) = display_name.map(|n| vcard::clean_line(n, 256)) {
        if !name.is_empty() {
            return name;
        }
    }
    let segment = href
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let decoded = percent_decode(segment).unwrap_or_else(|| segment.to_owned());
    vcard::clean_line(&decoded, 256)
}

/// `%XX` decoding, when the result is UTF-8.
pub(crate) fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes.get(i).copied()?;
        if b == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The heading letter of a sort key: `A`–`Z`, else `#`.
pub fn letter_of(key: &str) -> String {
    match key.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase().to_string(),
        _ => "#".to_owned(),
    }
}

/// Most bytes of a card's indexed name words ([`IndexRow::name_text`]).
pub const MAX_NAME_TEXT_BYTES: usize = 2 * 1024;
/// Most bytes of a card's whole search text ([`IndexRow::search_text`]):
/// the name words and the address words.
pub const MAX_SEARCH_TEXT_BYTES: usize = 4 * 1024;
/// Most email addresses of one card in the index (completion and the
/// sender check); the card itself keeps up to [`vcard::MAX_ENTRIES`].
pub const MAX_INDEXED_ADDRESSES: usize = 20;

/// An email address of a card as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexedEmail {
    /// [`address_key`] of the address.
    pub key: String,
    /// The address as the card gives it.
    pub address: String,
    /// Its label.
    pub label: Label,
    /// Its words ([`fold_tokens`]), each after a space.
    pub search: String,
}

/// What the index keeps of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexRow {
    pub is_group: bool,
    pub name: String,
    pub name_last_first: String,
    pub first_email: Option<String>,
    pub company: String,
    pub sort_first: String,
    pub sort_last: String,
    pub name_key: String,
    /// The words of the name, its parts (given, family, middle), the
    /// nickname and the company, each after a space, each once, at most
    /// [`MAX_NAME_TEXT_BYTES`].
    pub name_text: String,
    /// [`Self::name_text`] and the words of the addresses, at most
    /// [`MAX_SEARCH_TEXT_BYTES`].
    pub search_text: String,
    /// The card's email addresses, the preferred first, at most
    /// [`MAX_INDEXED_ADDRESSES`], each address once.
    pub emails: Vec<IndexedEmail>,
    /// How many email addresses the card has (also those not indexed).
    pub email_count: usize,
    /// The card's `UID` as lists find it ([`vcard::uid_key`]).
    pub uid_key: Option<String>,
    /// A list's members (at most [`vcard::MAX_MEMBERS`]).
    pub members: Vec<vcard::CardMember>,
    /// How many members a list has (also those not kept).
    pub member_count: u32,
    /// Whether the card could be read (a SOGo list member whose card cannot
    /// be read falls back to the address the list saved).
    pub readable: bool,
    /// What Find Duplicates compares beside the addresses
    /// ([`merge::DupIndex`]); `None` for a list or a card that cannot be
    /// read.
    pub dup: Option<merge::DupIndex>,
}

/// Bytes counted for each member row of a list beside its texts: the row
/// and its entry in the primary-key index (measured at about 40 to 50).
pub(crate) const MEMBER_ROW_BYTES: usize = 56;

impl IndexRow {
    /// The bytes it takes in the store, roughly (its texts), counted with
    /// the card against the storage caps ([`crate::store`]).
    pub fn stored_bytes(&self) -> usize {
        let members: usize = self
            .members
            .iter()
            .map(|m| {
                MEMBER_ROW_BYTES
                    + match m {
                        vcard::CardMember::Card(k) | vcard::CardMember::Address(k) => k.len(),
                        vcard::CardMember::Reference {
                            file,
                            address,
                            name,
                        } => {
                            file.as_ref().map_or(0, String::len)
                                + address.as_ref().map_or(0, String::len)
                                + name.len()
                        }
                        vcard::CardMember::Unusable => 0,
                    }
            })
            .sum();
        let texts = members
            + self.uid_key.as_ref().map_or(0, String::len)
            + self.name.len()
            + self.name_last_first.len()
            + self.first_email.as_ref().map_or(0, String::len)
            + self.company.len()
            + self.sort_first.len()
            + self.sort_last.len()
            + self.name_key.len()
            + self.name_text.len()
            + self.search_text.len();
        let emails: usize = self
            .emails
            .iter()
            .map(|e| {
                e.key.len()
                    + e.address.len()
                    + e.search.len()
                    + e.label.custom.as_ref().map_or(0, String::len)
                    + 32
            })
            .sum();
        let dup = self.dup.as_ref().map_or(0, |d| {
            d.name.len() + d.phones.len() + d.changed.as_ref().map_or(0, String::len)
        });
        texts + emails + dup + 64
    }
}

/// Appends each of `words` not in `text` yet, after a space, while `text`
/// stays within `max` bytes (a word that does not fit is left out, the
/// following ones still tried).
fn push_words(text: &mut String, words: &[String], max: usize) {
    for word in words {
        let mut needle = String::with_capacity(word.len() + 2);
        needle.push(' ');
        needle.push_str(word);
        needle.push(' ');
        if text.contains(&needle) {
            continue;
        }
        if text.len() + word.len() + 1 > max {
            continue;
        }
        text.push_str(word);
        text.push(' ');
    }
}

/// The index row of a card that cannot be read (found by nothing).
fn unreadable_row() -> IndexRow {
    IndexRow {
        is_group: false,
        name: String::new(),
        name_last_first: String::new(),
        first_email: None,
        company: String::new(),
        sort_first: String::new(),
        sort_last: String::new(),
        name_key: String::new(),
        name_text: " ".to_owned(),
        search_text: " ".to_owned(),
        emails: Vec::new(),
        email_count: 0,
        uid_key: None,
        members: Vec::new(),
        member_count: 0,
        readable: false,
        dup: None,
    }
}

/// [`index_row`], with a panic in the reading (a fault WeMailIt does not
/// know of) turned into the row of an unreadable card: the card is still
/// stored, and nothing else is affected.
pub(crate) fn index_row_guarded(raw: &[u8]) -> IndexRow {
    std::panic::catch_unwind(|| index_row(raw)).unwrap_or_else(|_| {
        tracing::warn!("a contact card could not be read (reading stopped); kept unreadable");
        unreadable_row()
    })
}

/// The index row of the card in `raw` (photos are not decoded).
pub(crate) fn index_row(raw: &[u8]) -> IndexRow {
    let card = match vcard::read_card(raw, false) {
        ReadCard::Card(card) => card,
        ReadCard::Unreadable(_) => return unreadable_row(),
    };
    let name = display_name(&card);
    let given = &card.name.given;
    let family = &card.name.family;
    let first_email = card.emails.first().map(|e| e.address.clone());
    let pick = |a: &str, b: &str| -> String {
        [a, b, card.company.as_str(), name.as_str()]
            .iter()
            .find(|s| !s.is_empty())
            .map_or_default(|s| fold(s))
    };
    let name_last_first = if !family.is_empty() && !given.is_empty() {
        format!("{family}, {given}")
    } else {
        name.clone()
    };
    // Words, not every suffix: a search word must start one of them.
    let mut name_text = String::from(" ");
    for part in [
        name.as_str(),
        given,
        family,
        &card.name.additional,
        &card.nickname,
        &card.company,
    ] {
        push_words(&mut name_text, &fold_tokens(part), MAX_NAME_TEXT_BYTES);
    }
    let mut search_text = name_text.clone();
    let mut emails: Vec<IndexedEmail> = Vec::new();
    for email in &card.emails {
        let key = address_key(&email.address);
        if emails.len() >= MAX_INDEXED_ADDRESSES || emails.iter().any(|e| e.key == key) {
            continue;
        }
        let words = fold_tokens(&email.address);
        let mut search = String::from(" ");
        push_words(&mut search, &words, usize::MAX);
        push_words(&mut search_text, &words, MAX_SEARCH_TEXT_BYTES);
        emails.push(IndexedEmail {
            key,
            address: email.address.clone(),
            label: email.label.clone(),
            search,
        });
    }
    let is_group = card.kind == CardKind::Group;
    IndexRow {
        dup: (!is_group).then(|| merge::dup_index(&card, raw)),
        is_group,
        uid_key: card.uid_key.clone(),
        member_count: if is_group { card.member_count } else { 0 },
        members: if is_group {
            card.members.clone()
        } else {
            Vec::new()
        },
        name_key: name_key(&name),
        sort_first: pick(given, family),
        sort_last: pick(family, given),
        name,
        name_last_first,
        first_email,
        company: card.company.clone(),
        name_text,
        search_text,
        emails,
        email_count: card.emails.len(),
        readable: true,
    }
}

/// The folded words of a search or completion text (at most
/// [`MAX_QUERY_WORDS`] of [`MAX_QUERY_CHARS`] characters; longer text is
/// refused by the caller), also split at `@ . _ - +` as the indexed words
/// are: each must start an indexed word.
pub(crate) fn query_words(text: &str) -> Vec<String> {
    let mut words = fold_tokens(text);
    words.dedup();
    words
}

/// Whether every word of `words` starts a word of `text` (both folded):
/// at its start or after a space, `@`, `.`, `_`, `-` or `+`.
pub(crate) fn words_start(text: &str, words: &[String]) -> bool {
    let text = fold(text);
    words.iter().all(|w| {
        text.match_indices(w.as_str()).any(|(i, _)| {
            i == 0
                || text
                    .get(..i)
                    .and_then(|before| before.chars().last())
                    .is_some_and(|c| matches!(c, ' ' | '@' | '.' | '_' | '-' | '+'))
        })
    })
}
