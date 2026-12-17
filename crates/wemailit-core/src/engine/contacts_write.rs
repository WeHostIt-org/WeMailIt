//! The contacts changes of an owner's scope (Contacts round two): new,
//! changed, deleted, copied and restored contacts, Recently Deleted and
//! export ([`crate::contacts::edit`]).
//!
//! - **Ids first.** Every id is looked up within the owner and the accounts
//!   the scope sees before anything else of the request is looked at; a
//!   foreign id and a missing one are the same "not found".
//! - **Only writable books.** Whether a book can be changed is the stored
//!   collection's (from the server's privileges), never the caller's word:
//!   a read-only book is refused ([`Error::Refused`]).
//! - **Never over a newer version.** A change is sent with `If-Match` (the
//!   stored `ETag`, which must be the version the caller read), a new card
//!   with `If-None-Match: *`; a `412` writes nothing and the newer version is
//!   fetched and stored. After every write the card is fetched again, so
//!   what is stored is what the server keeps.
//! - **One DAV operation per account at a time** ([`DavClaim`]): a change
//!   waits a little for a running sync, then is busy.
//! - A deleted contact's card is kept under Recently Deleted for 30 days
//!   (store migration 12) so Restore can put it back.

use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;

use super::contacts::{contact_not_found, unix_now};
use super::dav::{ended, DavClaim, DavOpen, Ended};
use super::{Access, Scope};
use crate::contacts::edit::{self, Applied, ContactFields, NotEditable, MAX_CARD_BYTES};
use crate::contacts::{
    ContactWrite, ContactsExport, DeleteOutcome, DeleteResult, DeletedContact, ExportTarget,
    RestoreOutcome, RestoreResult, MAX_DELETE, MAX_EXPORT, MAX_EXPORT_BYTES,
};
use crate::dav::client::{Condition, DavSession, WriteOutcome};
use crate::dav::sync::{self, Fetched};
use crate::dav::{path_key, DavKind, DavUnavailable};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId, DavItemId};
use crate::store::{ExportText, ItemIndex, KeptCopy, NewItem, StoredCollection, WritableContact};

/// How long a change waits for a running sync of the account.
const CLAIM_WAIT: Duration = Duration::from_secs(3);

pub(super) fn refused(why: NotEditable) -> Error {
    Error::Refused(why.reason().to_owned())
}

/// The error of a contacts service that cannot be used now.
fn unavailable_error(reason: DavUnavailable) -> Error {
    Error::dav(Error::Io {
        context: "reaching the contacts service",
        message: format!("{reason:?}"),
    })
}

/// The error of a contacts service that refused the saved password (never
/// marks the password: mail may work with it).
fn sign_in_error() -> Error {
    Error::dav(Error::CommandFailed {
        command: "sign-in",
        code: None,
        reason: String::new(),
    })
}

fn book_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "address book",
        id: id.0,
    }
}

/// Runs `f` on the blocking pool; a panic in it is an internal error.
pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)))
        .await
        .map_err(|_| Error::Internal("writing a card stopped".into()))?
        .map_err(|_| Error::Internal("writing a card failed".into()))
}

/// What a `PUT` of a card did.
pub(super) enum Put {
    /// Written; the card as fetched again (if it could be).
    Done {
        fetched: Option<Fetched>,
        etag: Option<String>,
    },
    /// `412`: changed on the server (or, for a new card, something is
    /// there); the card there now, if it could be fetched.
    Changed(Option<Fetched>),
    /// `404`/`410`: the card or its book is gone.
    Gone,
}

/// Fetches the card at `href` of book `book_href` (only an answer for that
/// very card: another item a faulty server sends is not taken for it).
pub(super) async fn fetch_one(
    session: &mut DavSession,
    book_href: &str,
    href: &str,
) -> Option<Fetched> {
    let key = path_key(href);
    sync::fetch(session, DavKind::Contacts, book_href, &[href.to_owned()])
        .await
        .ok()
        .and_then(|batch| {
            batch
                .items
                .into_iter()
                .find(|item| path_key(&item.href) == key)
        })
}

/// The contact of a card saved on the server but not stored here (`kept`
/// false): read from the card as written, not editable, with the id it has
/// here (`0` for a new or copied one).
fn unkept_card(
    book: &StoredCollection,
    id: Option<DavItemId>,
    raw: &[u8],
) -> crate::contacts::ContactCard {
    use crate::contacts::vcard::{read_card, ReadCard};
    let row = crate::contacts::index_row_guarded(raw);
    let card = match std::panic::catch_unwind(|| read_card(raw, true)) {
        Ok(ReadCard::Card(card)) => Ok(card),
        Ok(ReadCard::Unreadable(why)) => Err(why),
        Err(_) => Err(crate::contacts::vcard::Unreadable::NotVCard),
    };
    crate::contacts::ContactCard {
        summary: crate::contacts::ContactSummary {
            id: id.unwrap_or(DavItemId(0)),
            book: book.public.id,
            account: book.public.account,
            listed_name: row.name.clone(),
            letter: crate::contacts::letter_of(&row.sort_first),
            name: row.name,
            email: row.first_email,
            company: row.company,
            read_only: book.public.read_only,
            list: row.is_group,
            members: row.member_count,
        },
        book_name: crate::contacts::book_name(
            book.public.display_name.as_deref(),
            &book.public.href,
        ),
        card,
        revision: None,
        editable: Err(NotEditable::NotKept),
        fields: None,
        list: None,
    }
}

impl Scope {
    /// The claim of account `id`'s DAV operations, waiting at most
    /// [`CLAIM_WAIT`] for a running sync.
    async fn write_claim(&self, id: AccountId) -> Result<DavClaim> {
        let deadline = Instant::now() + CLAIM_WAIT;
        loop {
            match DavClaim::take(&self.engine.inner, id) {
                Err(Error::Busy(_)) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                other => return other,
            }
        }
    }

    /// Runs `work` in a session with account `account`'s contacts service
    /// on `host` (the book's), under the account's gate and claim.
    pub(super) async fn in_session<T>(
        &self,
        account: AccountId,
        host: &str,
        work: impl AsyncFnOnce(&mut DavSession) -> Result<T>,
    ) -> Result<T> {
        let access = self.access(account, Access::Shared).await?;
        let claim = self.write_claim(account).await?;
        let found = access.account.clone();
        let deadline = Instant::now() + self.inner().dav.times().discovery;
        let run = async {
            let mut session = match self.open_dav(&found, deadline).await? {
                DavOpen::Unavailable(reason) => return Err(unavailable_error(reason)),
                DavOpen::SignInRefused => return Err(sign_in_error()),
                DavOpen::Ready(session, opened) if opened == host => session,
                DavOpen::Ready(..) => {
                    return Err(Error::NotFound {
                        what: "address book",
                        id: 0,
                    })
                }
            };
            match work(&mut session).await {
                Ok(done) => Ok(done),
                Err(e) => Err(match ended(e) {
                    Ended::Unavailable(reason) => unavailable_error(reason),
                    Ended::SignInRefused => sign_in_error(),
                    Ended::Failed(e) => e,
                }),
            }
        };
        Box::pin(access.interruptible(claim.until_cancelled(async {
            tokio::time::timeout_at(deadline, Box::pin(run))
                .await
                .map_err(|_| Error::dav(Error::Timeout("the contacts service took too long")))?
        })))
        .await
    }

    /// `PUT`s `body` at `href` of `book` under `condition` (as a SOGo list
    /// or a vCard, by its first line), then fetches the card again.
    pub(super) async fn put_card(
        &self,
        book: &StoredCollection,
        href: &str,
        body: Vec<u8>,
        condition: Condition,
    ) -> Result<Put> {
        let book_href = book.public.href.clone();
        let content_type = crate::contacts::lists::content_type(&body);
        self.in_session(
            book.public.account,
            &book.host,
            async |session: &mut DavSession| {
                let url = session.endpoint().url(href)?;
                Ok(
                    match session.put(url, body, content_type, condition).await? {
                        WriteOutcome::Done { etag } => Put::Done {
                            fetched: fetch_one(session, &book_href, href).await,
                            etag,
                        },
                        WriteOutcome::Changed => {
                            Put::Changed(fetch_one(session, &book_href, href).await)
                        }
                        WriteOutcome::Gone => Put::Gone,
                    },
                )
            },
        )
        .await
    }

    /// `PUT`s a new card where nothing is (`If-None-Match: *`), trying the
    /// `(href, body)` forms in order: every form but the last may be refused
    /// by the server as a format it does not take (`403`, `415`, `422`),
    /// and the next one is tried. The form written and its outcome.
    pub(super) async fn put_new_card(
        &self,
        book: &StoredCollection,
        forms: Vec<(String, Vec<u8>)>,
    ) -> Result<(String, Vec<u8>, Put)> {
        let book_href = book.public.href.clone();
        let last = forms.len().saturating_sub(1);
        self.in_session(
            book.public.account,
            &book.host,
            async |session: &mut DavSession| {
                let mut refused_status = None;
                for (i, (href, body)) in forms.into_iter().enumerate() {
                    let url = session.endpoint().url(&href)?;
                    let content_type = crate::contacts::lists::content_type(&body);
                    let outcome = if i == last {
                        session
                            .put(url, body.clone(), content_type, Condition::IfNoneMatchAny)
                            .await?
                    } else {
                        match session
                            .put_format(url, body.clone(), content_type, Condition::IfNoneMatchAny)
                            .await?
                        {
                            Ok(outcome) => outcome,
                            Err(status) => {
                                refused_status = Some(status);
                                continue;
                            }
                        }
                    };
                    if let Some(status) = refused_status {
                        tracing::info!(
                            status,
                            content_type,
                            "the contacts server did not take the first format; written in another"
                        );
                    }
                    let put = match outcome {
                        WriteOutcome::Done { etag } => Put::Done {
                            fetched: fetch_one(session, &book_href, &href).await,
                            etag,
                        },
                        WriteOutcome::Changed => {
                            Put::Changed(fetch_one(session, &book_href, &href).await)
                        }
                        WriteOutcome::Gone => Put::Gone,
                    };
                    return Ok((href, body, put));
                }
                Err(Error::Busy("Saving did not work; try again".into()))
            },
        )
        .await
    }

    /// Stores `item` (fetched from `book`) with its index; returns its id
    /// here, `None` when the storage caps left it out or the book is gone.
    pub(super) async fn store_card(
        &self,
        book: &StoredCollection,
        item: Fetched,
    ) -> Result<Option<DavItemId>> {
        let (item, index) = blocking(move || {
            let index = ItemIndex::of(DavKind::Contacts, &item.body);
            (item, index)
        })
        .await?;
        let owner = self.owner.clone();
        let (account, id, host, caps) = (
            book.public.account,
            book.public.id,
            book.host.clone(),
            self.dav_caps(),
        );
        self.db()
            .call(move |s| {
                let stored = s.store_dav_items(
                    &owner,
                    account,
                    id,
                    &host,
                    &[NewItem {
                        href: &item.href,
                        key: &item.key,
                        etag: item.etag.as_deref(),
                        raw: &item.body,
                        index: &index,
                    }],
                    caps,
                )?;
                match stored {
                    Some(done) if done.stored == 1 => s.dav_item_id(&owner, id, &item.key),
                    _ => Ok(None),
                }
            })
            .await
    }

    /// The contact `id` looked up for a change (404 for anything not the
    /// owner's in the accounts the scope sees).
    pub(super) async fn writable(&self, id: DavItemId) -> Result<WritableContact> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.writable_contact(&owner, &visible, id))
            .await?
            .ok_or_else(|| contact_not_found(id))
    }

    /// Address book `id` of the owner (shown, on an account the scope sees,
    /// on its current host).
    pub(super) async fn contacts_book(&self, id: DavCollectionId) -> Result<StoredCollection> {
        let stored = self
            .stored_collection(id)
            .await
            .map_err(|_| book_not_found(id))?;
        if stored.public.kind != DavKind::Contacts || !stored.public.shown {
            return Err(book_not_found(id));
        }
        Ok(stored)
    }

    /// [`OwnerHandle::check_address_book`](crate::OwnerHandle::check_address_book).
    pub(crate) async fn check_address_book(&self, id: DavCollectionId) -> Result<()> {
        self.contacts_book(id).await.map(|_| ())
    }

    /// [`OwnerHandle::check_contact`](crate::OwnerHandle::check_contact).
    pub(crate) async fn check_contact(&self, id: DavItemId) -> Result<()> {
        self.writable(id).await.map(|_| ())
    }

    /// The card stored after a write, as [`ContactWrite::Saved`]; `id` is
    /// the contact's id here for a change (`None`: a new card). The write
    /// happened: a failure to store it here is `kept: false`, never an
    /// error (which would invite saving a second card).
    pub(super) async fn saved(
        &self,
        book: &StoredCollection,
        href: &str,
        id: Option<DavItemId>,
        put: Put,
        written: Vec<u8>,
    ) -> Result<ContactWrite> {
        match put {
            Put::Done { fetched, etag } => {
                let item = fetched.unwrap_or_else(|| Fetched {
                    href: href.to_owned(),
                    key: path_key(href),
                    etag,
                    body: written,
                });
                let body = item.body.clone();
                let stored = match self.store_card(book, item).await {
                    Ok(stored) => stored,
                    Err(e) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %book.public.account,
                            error = %e,
                            "a saved contact could not be stored here"
                        );
                        None
                    }
                };
                let contact = match stored {
                    Some(id) => self.contact(id).await.ok(),
                    None => None,
                };
                let kept = contact.is_some();
                let contact = match contact {
                    Some(c) => c,
                    None => {
                        blocking({
                            let book = book.clone();
                            move || unkept_card(&book, id, &body)
                        })
                        .await?
                    }
                };
                Ok(ContactWrite::Saved {
                    kept,
                    contact,
                    account: book.public.account,
                    book: book.public.id,
                })
            }
            Put::Changed(fetched) => {
                let contact = match fetched {
                    Some(item) => match self.store_card(book, item).await? {
                        Some(id) => self.contact(id).await.ok(),
                        None => None,
                    },
                    None => None,
                };
                Ok(ContactWrite::Changed {
                    contact,
                    merged: None,
                })
            }
            Put::Gone => Ok(ContactWrite::Gone),
        }
    }

    /// `changed` with the newer version of contact `id` and, when it is
    /// editable, the change from `base` to `fields` merged onto it.
    fn changed(
        contact: Option<crate::contacts::ContactCard>,
        base: &ContactFields,
        fields: &ContactFields,
    ) -> ContactWrite {
        let merged = contact
            .as_ref()
            .and_then(|c| c.fields.as_ref())
            .map(|newer| edit::merge(base, fields, &newer.fields));
        ContactWrite::Changed { contact, merged }
    }

    /// [`OwnerHandle::create_contact`](crate::OwnerHandle::create_contact).
    pub(crate) async fn create_contact(
        &self,
        book: DavCollectionId,
        fields: ContactFields,
    ) -> Result<ContactWrite> {
        let stored = self.contacts_book(book).await?;
        if stored.public.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let now = unix_now();
        let problems = edit::check(None, &fields, edit::year_of(now));
        if !problems.is_empty() {
            return Ok(ContactWrite::Invalid(problems));
        }
        let fields = fields.normalized();
        let uid = edit::new_uid()?;
        let card_uid = uid.clone();
        let body = blocking(move || edit::new_card(&card_uid, &fields, now)).await?;
        if body.len() > MAX_CARD_BYTES {
            return Ok(ContactWrite::Invalid(vec![edit::too_large()]));
        }
        let href = member_href(&stored.public.href, &uid);
        let put = self
            .put_card(&stored, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        if let Put::Changed(_) = put {
            // Something is at a new random address: never written over.
            return Err(Error::Busy(
                "Saving the contact did not work; try again".into(),
            ));
        }
        self.saved(&stored, &href, None, put, body).await
    }

    /// [`OwnerHandle::update_contact`](crate::OwnerHandle::update_contact).
    ///
    /// `base` must be the stored card's fields ([`edit::editor_fields`]):
    /// when it is not, nothing is written and the answer is `Changed`
    /// (with the change merged onto the stored version). What the card
    /// already has is decided from the stored card, never from `base`.
    pub(crate) async fn update_contact(
        &self,
        id: DavItemId,
        revision: String,
        base: ContactFields,
        fields: ContactFields,
    ) -> Result<ContactWrite> {
        let c = self.writable(id).await?;
        if c.list {
            return Err(refused(NotEditable::List));
        }
        if c.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let now = unix_now();
        let problems = edit::check_base(&base);
        if !problems.is_empty() {
            return Ok(ContactWrite::Invalid(problems));
        }
        let base = base.normalized();
        let Some(etag) = c.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        if etag != revision {
            let fields = fields.normalized();
            return Ok(Self::changed(self.contact(id).await.ok(), &base, &fields));
        }
        let raw = c.raw.clone();
        let stored = blocking(move || edit::editor_fields(&raw))
            .await?
            .map_err(refused)?;
        let problems = edit::check(Some(&stored), &fields, edit::year_of(now));
        if !problems.is_empty() {
            return Ok(ContactWrite::Invalid(problems));
        }
        let fields = fields.normalized();
        if base != stored.fields {
            // Not what the stored card reads as: never written over.
            return Ok(Self::changed(self.contact(id).await.ok(), &base, &fields));
        }
        let raw = c.raw.clone();
        let mine = fields.clone();
        let applied = blocking(move || edit::apply(&raw, &stored.fields, &fields, now))
            .await?
            .map_err(refused)?;
        let body = match applied {
            Applied::Unchanged => {
                let contact = self.contact(id).await?;
                return Ok(ContactWrite::Saved {
                    contact,
                    kept: true,
                    account: c.account,
                    book: c.book,
                });
            }
            Applied::Changed(body) => body,
        };
        if body.len() > MAX_CARD_BYTES {
            return Ok(ContactWrite::Invalid(vec![edit::too_large()]));
        }
        let book = self.contacts_book(c.book).await?;
        let put = self
            .put_card(&book, &c.href, body.clone(), Condition::IfMatch(etag))
            .await?;
        if let Put::Gone = put {
            self.forget_card(&c).await?;
        }
        Ok(
            match self.saved(&book, &c.href, Some(c.id), put, body).await? {
                ContactWrite::Changed { contact, .. } => Self::changed(contact, &base, &mine),
                other => other,
            },
        )
    }

    /// Removes the stored card of `c` (gone from the server).
    pub(super) async fn forget_card(&self, c: &WritableContact) -> Result<()> {
        let owner = self.owner.clone();
        let (account, book, host, key) = (c.account, c.book, c.host.clone(), c.key.clone());
        self.db()
            .call(move |s| s.remove_dav_item(&owner, account, book, &host, &key))
            .await
            .map(|_| ())
    }

    /// [`OwnerHandle::copy_contact`](crate::OwnerHandle::copy_contact).
    pub(crate) async fn copy_contact(
        &self,
        id: DavItemId,
        book: DavCollectionId,
    ) -> Result<ContactWrite> {
        let source = self.writable(id).await?;
        let target = self.contacts_book(book).await?;
        if source.list {
            return Err(refused(NotEditable::List));
        }
        if target.public.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let now = unix_now();
        let uid = edit::new_uid()?;
        let card_uid = uid.clone();
        let raw = source.raw.clone();
        let body = blocking(move || {
            if matches!(
                crate::contacts::vcard::read_card(&raw, false),
                crate::contacts::vcard::ReadCard::Unreadable(_)
            ) {
                return None;
            }
            edit::with_new_uid(&raw, &card_uid, now)
        })
        .await?
        .ok_or_else(|| refused(NotEditable::Unreadable))?;
        if body.len() > MAX_CARD_BYTES {
            return Ok(ContactWrite::Invalid(vec![edit::too_large()]));
        }
        let href = member_href(&target.public.href, &uid);
        let put = self
            .put_card(&target, &href, body.clone(), Condition::IfNoneMatchAny)
            .await?;
        if let Put::Changed(_) = put {
            return Err(Error::Busy(
                "Copying the contact did not work; try again".into(),
            ));
        }
        self.saved(&target, &href, None, put, body).await
    }

    /// [`OwnerHandle::delete_contacts`](crate::OwnerHandle::delete_contacts).
    pub(crate) async fn delete_contacts(&self, ids: Vec<DavItemId>) -> Result<Vec<DeleteResult>> {
        if ids.is_empty() || ids.len() > MAX_DELETE {
            return Err(Error::invalid_config(
                "contacts",
                format!("must be 1 to {MAX_DELETE} contacts"),
            ));
        }
        let mut unique: Vec<DavItemId> = Vec::new();
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        // Every id first: one not the owner's ends the request before
        // anything is deleted.
        let mut contacts = Vec::with_capacity(unique.len());
        for id in &unique {
            contacts.push(self.writable(*id).await?);
        }
        // Lists are deleted the same way (round four): their members are
        // other cards and stay as they are.
        if contacts.iter().any(|c| c.read_only) {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let mut outcomes: HashMap<DavItemId, DeleteOutcome> = HashMap::new();
        let mut accounts: Vec<AccountId> = Vec::new();
        for c in &contacts {
            if !accounts.contains(&c.account) {
                accounts.push(c.account);
            }
        }
        for (n, account) in accounts.iter().enumerate() {
            let group: Vec<&WritableContact> =
                contacts.iter().filter(|c| c.account == *account).collect();
            let host = group.first().map_or_else(String::new, |c| c.host.clone());
            let result = self
                .in_session(*account, &host, async |session: &mut DavSession| {
                    let mut done: Vec<(DavItemId, DeleteOutcome)> = Vec::new();
                    // The first copy this request kept for the account: its
                    // copies are never dropped to make room for the next.
                    let mut first: Option<i64> = None;
                    for c in &group {
                        let outcome = match self.delete_one(session, c, &mut first).await {
                            Ok(outcome) => outcome,
                            Err(e) => {
                                tracing::info!(
                                    owner = %self.owner,
                                    account = %account,
                                    error = %e,
                                    "deleting a contact failed"
                                );
                                DeleteOutcome::Unavailable { copy: None }
                            }
                        };
                        let stop = matches!(outcome, DeleteOutcome::Unavailable { .. });
                        done.push((c.id, outcome));
                        if stop {
                            break;
                        }
                    }
                    Ok(done)
                })
                .await;
            match result {
                Ok(done) => outcomes.extend(done),
                // Nothing done yet: the request's error (busy, gone).
                Err(e @ (Error::Busy(_) | Error::NotFound { .. }))
                    if n == 0 && outcomes.is_empty() =>
                {
                    return Err(e)
                }
                Err(_) => {
                    for c in &group {
                        outcomes.insert(c.id, DeleteOutcome::Unavailable { copy: None });
                    }
                }
            }
        }
        Ok(contacts
            .iter()
            .map(|c| DeleteResult {
                id: c.id,
                account: c.account,
                outcome: outcomes.remove(&c.id).unwrap_or(DeleteOutcome::NotTried),
                list: c.list,
            })
            .collect())
    }

    /// Deletes one contact on the server (if it is still the version
    /// stored), its copy kept under Recently Deleted first: no copy, no
    /// delete. `first` is the first copy this request kept for the account.
    async fn delete_one(
        &self,
        session: &mut DavSession,
        c: &WritableContact,
        first: &mut Option<i64>,
    ) -> Result<DeleteOutcome> {
        let book = self.contacts_book(c.book).await?;
        let Some(etag) = c.etag.clone() else {
            // No version to delete against: never deleted blind.
            return Ok(DeleteOutcome::Changed);
        };
        let url = session.endpoint().url(&c.href)?;
        let owner = self.owner.clone();
        let copy_of = c.clone();
        let at = unix_now();
        let floor = *first;
        let kept = self
            .db()
            .call(move |s| s.keep_deleted_copy(&owner, &copy_of, at, floor))
            .await?;
        let copy = match kept {
            KeptCopy::Kept(copy) => copy,
            KeptCopy::NoRoom | KeptCopy::NotHere => return Ok(DeleteOutcome::CopyNotKept),
        };
        if first.is_none() {
            *first = Some(copy);
        }
        let answer = match session.delete(url, etag).await {
            Ok(answer) => answer,
            Err(e) => {
                // No answer: the delete may have happened, so the copy
                // stays (Restore says `exists` if it did not).
                tracing::info!(
                    owner = %self.owner,
                    account = %c.account,
                    error = %e,
                    "deleting a contact got no answer; its copy is kept"
                );
                return Ok(DeleteOutcome::Unavailable { copy: Some(copy) });
            }
        };
        match answer {
            WriteOutcome::Done { .. } => {
                if let Err(e) = self.forget_card(c).await {
                    // The next sync removes it.
                    tracing::info!(
                        owner = %self.owner,
                        account = %c.account,
                        error = %e,
                        "a deleted contact is still stored here"
                    );
                }
                if c.list {
                    // A deleted list's changes can no longer be undone (Restore
                    // puts it back as it was when deleted).
                    let (account, href) = (c.account, c.href.clone());
                    let _ = self
                        .db()
                        .call(move |s| s.forget_list_undo(account, &href, at))
                        .await;
                }
                Ok(DeleteOutcome::Deleted { copy })
            }
            WriteOutcome::Changed => {
                // Not deleted: the copy goes again.
                let account = c.account;
                self.db()
                    .call(move |s| s.remove_deleted(account, copy))
                    .await?;
                if *first == Some(copy) {
                    *first = None;
                }
                if let Some(item) = fetch_one(session, &book.public.href, &c.href).await {
                    self.store_card(&book, item).await?;
                }
                Ok(DeleteOutcome::Changed)
            }
            WriteOutcome::Gone => {
                // Gone already: the copy taken just before is kept.
                self.forget_card(c).await?;
                Ok(DeleteOutcome::Gone { copy: Some(copy) })
            }
        }
    }

    /// [`OwnerHandle::deleted_contacts`](crate::OwnerHandle::deleted_contacts).
    pub(crate) async fn deleted_contacts(&self) -> Result<Vec<DeletedContact>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.deleted_contacts(&owner, &visible, now))
            .await
    }

    /// [`OwnerHandle::restore_contacts`](crate::OwnerHandle::restore_contacts).
    pub(crate) async fn restore_contacts(&self, ids: Vec<i64>) -> Result<Vec<RestoreResult>> {
        if ids.is_empty() || ids.len() > MAX_DELETE {
            return Err(Error::invalid_config(
                "contacts",
                format!("must be 1 to {MAX_DELETE} contacts"),
            ));
        }
        let visible = self.visible().await?;
        let now = unix_now();
        let mut copies = Vec::new();
        for id in ids {
            if copies
                .iter()
                .any(|c: &crate::store::DeletedCopy| c.id == id)
            {
                continue;
            }
            let owner = self.owner.clone();
            let seen = visible.clone();
            let copy = self
                .db()
                .read(move |s| s.deleted_copy(&owner, &seen, id, now))
                .await?
                .ok_or(Error::NotFound {
                    what: "deleted contact",
                    id,
                })?;
            copies.push(copy);
        }
        let mut out = Vec::with_capacity(copies.len());
        let mut failed = false;
        for copy in copies {
            let outcome = if failed {
                RestoreOutcome::NotTried
            } else {
                match self.restore_one(&copy).await {
                    Ok(outcome) => outcome,
                    Err(e @ (Error::Busy(_) | Error::NotFound { .. })) if out.is_empty() => {
                        return Err(e)
                    }
                    Err(e) => {
                        tracing::info!(
                            owner = %self.owner,
                            account = %copy.account,
                            error = %e,
                            "restoring a contact failed"
                        );
                        failed = true;
                        RestoreOutcome::Unavailable
                    }
                }
            };
            out.push(RestoreResult {
                id: copy.id,
                account: copy.account,
                book: copy.book,
                outcome,
            });
        }
        Ok(out)
    }

    async fn restore_one(&self, copy: &crate::store::DeletedCopy) -> Result<RestoreOutcome> {
        let book = match self.contacts_book(copy.book).await {
            Ok(book) if !book.public.read_only && book.host == copy.host => book,
            _ => return Ok(RestoreOutcome::BookGone),
        };
        let put = self
            .put_card(
                &book,
                &copy.href,
                copy.raw.clone(),
                Condition::IfNoneMatchAny,
            )
            .await?;
        match put {
            Put::Done { fetched, etag } => {
                let item = fetched.unwrap_or_else(|| Fetched {
                    href: copy.href.clone(),
                    key: path_key(&copy.href),
                    etag,
                    body: copy.raw.clone(),
                });
                let contact = self.store_card(&book, item).await?;
                let owner_account = copy.account;
                let id = copy.id;
                self.db()
                    .call(move |s| s.remove_deleted(owner_account, id))
                    .await?;
                Ok(RestoreOutcome::Restored { contact })
            }
            Put::Changed(_) => Ok(RestoreOutcome::Exists),
            Put::Gone => Ok(RestoreOutcome::BookGone),
        }
    }

    /// [`OwnerHandle::export_contacts`](crate::OwnerHandle::export_contacts).
    pub(crate) async fn export_contacts(&self, target: ExportTarget) -> Result<ContactsExport> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let too_large =
            || Error::TooMany("These contacts are more than WeMailIt exports at once".into());
        let (file, name): (ExportText, String) = match target {
            ExportTarget::Contacts(ids) => {
                if ids.is_empty() || ids.len() > MAX_EXPORT {
                    return Err(Error::invalid_config(
                        "contacts",
                        format!("must be 1 to {MAX_EXPORT} contacts"),
                    ));
                }
                for id in &ids {
                    self.writable(*id).await?;
                }
                let several = ids.len() > 1;
                let (file, first) = self
                    .db()
                    .read(move |s| s.contacts_export(&owner, &visible, &ids, MAX_EXPORT_BYTES))
                    .await?
                    .ok_or_else(too_large)?;
                (
                    file,
                    if several {
                        "contacts".to_owned()
                    } else {
                        first
                    },
                )
            }
            ExportTarget::Book(book) => {
                let stored = self.contacts_book(book).await?;
                let file = self
                    .db()
                    .read(move |s| s.book_export(&owner, book, MAX_EXPORT_BYTES))
                    .await?
                    .ok_or_else(too_large)?;
                let name = crate::contacts::book_name(
                    stored.public.display_name.as_deref(),
                    &stored.public.href,
                );
                (file, name)
            }
        };
        Ok(ContactsExport {
            name: crate::contacts::export_file_stem(&name),
            vcard: file.text,
            count: file.count,
            skipped: file.skipped,
        })
    }
}

/// The path of a new member named `uid` of the book at `book`.
fn member_href(book: &str, uid: &str) -> String {
    if book.ends_with('/') {
        format!("{book}{uid}.vcf")
    } else {
        format!("{book}/{uid}.vcf")
    }
}
