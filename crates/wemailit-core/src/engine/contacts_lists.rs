//! Writing contact lists (Contacts, round four,
//! `design/mockups/contact-lists-and-merge.html` decisions 1 to 7): a new
//! list, a list changed (renamed, members added and removed), a change
//! undone, a list copied into a writable book, and the lists a contact is
//! in. Deleting a list is [`Scope::delete_contacts`]: its copy goes to
//! Recently Deleted for 30 days like a contact's, and its members stay.
//!
//! The same rules as for contacts (`contacts_write.rs`): ids first (a
//! foreign id is "not found"), only writable books (the stored
//! collection's word), never over a newer version (`If-Match`, a new list
//! with `If-None-Match: *`), one DAV operation per account at a time, and
//! the card fetched again after every write. A change is written line by
//! line ([`crate::contacts::lists`]): what WeMailIt does not change stays
//! byte for byte.

use super::contacts::{contact_not_found, unix_now};
use super::contacts_write::{blocking, refused, Put};
use super::Scope;
use crate::contacts::edit::{self, Applied, FieldProblem, NotEditable, MAX_CARD_BYTES};
use crate::contacts::lists::{
    self, check_address_member, check_name, ListChange, ListFormat, ListRefused, MemberLine,
    NewMember, MAX_ADD_MEMBERS, MAX_REMOVE_MEMBERS,
};
use crate::contacts::{ContactWrite, ListMembership, ListSave};
use crate::dav::client::Condition;
use crate::dav::path_key;
use crate::error::{Error, Result};
use crate::model::{DavCollectionId, DavItemId};
use crate::store::{StoredCollection, WritableContact};

/// Most characters of a member key named to remove.
const MAX_KEY_CHARS: usize = 1_024;

fn list_not_found(id: DavItemId) -> Error {
    Error::NotFound {
        what: "list",
        id: id.0,
    }
}

fn problem(field: impl Into<String>, code: &'static str, message: &str) -> FieldProblem {
    FieldProblem {
        field: field.into(),
        code,
        message: message.to_owned(),
    }
}

/// A refusal of [`lists`] as the engine's answer.
fn refusal(why: ListRefused) -> Result<ListSave> {
    match why {
        ListRefused::NotEditable(why) => Err(refused(why)),
        ListRefused::Invalid(problems) => Ok(invalid(problems)),
    }
}

fn invalid(problems: Vec<FieldProblem>) -> ListSave {
    ListSave {
        write: ContactWrite::Invalid(problems),
        undo: None,
    }
}

fn no_undo(write: ContactWrite) -> ListSave {
    ListSave { write, undo: None }
}

/// The path of a new list named `uid` with file name ending `ext` in the
/// book at `book`.
fn list_href(book: &str, uid: &str, ext: &str) -> String {
    if book.ends_with('/') {
        format!("{book}{uid}.{ext}")
    } else {
        format!("{book}/{uid}.{ext}")
    }
}

impl Scope {
    /// The members to add as written, each looked up in book `book` (the
    /// list's own: decision 2); field problems for those that cannot be.
    /// A contact that is not the owner's is "not found".
    async fn member_lines(
        &self,
        book: DavCollectionId,
        members: Vec<NewMember>,
    ) -> Result<std::result::Result<Vec<MemberLine>, Vec<FieldProblem>>> {
        if members.len() > MAX_ADD_MEMBERS {
            return Ok(Err(vec![problem(
                "add",
                "too_many",
                &format!("Add up to {MAX_ADD_MEMBERS} members at once."),
            )]));
        }
        let mut out = Vec::with_capacity(members.len());
        let mut problems = Vec::new();
        for (i, m) in members.into_iter().enumerate() {
            let field = format!("add.{i}");
            match m {
                NewMember::Contact(id) => {
                    let c = self.writable(id).await?;
                    if c.book != book {
                        problems.push(problem(
                            field,
                            "other_book",
                            "Only contacts of the list's own address book can be members.",
                        ));
                        continue;
                    }
                    if c.list {
                        problems.push(problem(
                            field,
                            "list",
                            "A list cannot be put inside a list.",
                        ));
                        continue;
                    }
                    let (raw, href) = (c.raw.clone(), c.href.clone());
                    let (uid, file) =
                        blocking(move || (lists::card_uid(&raw), lists::file_name(&href))).await?;
                    out.push(MemberLine::Card {
                        uid,
                        file,
                        email: c.email.clone(),
                        name: c.name.clone(),
                    });
                }
                NewMember::Address { address, name } => {
                    let found = check_address_member(&field, &address, &name);
                    if found.is_empty() {
                        out.push(MemberLine::Address {
                            address: address.trim().to_owned(),
                            name: name.trim().to_owned(),
                        });
                    } else {
                        problems.extend(found);
                    }
                }
            }
        }
        Ok(if problems.is_empty() {
            Ok(out)
        } else {
            Err(problems)
        })
    }

    /// List `id` looked up for a change: the owner's, a list.
    async fn writable_list(&self, id: DavItemId) -> Result<WritableContact> {
        let c = self.writable(id).await.map_err(|e| match e {
            Error::NotFound { .. } => list_not_found(id),
            other => other,
        })?;
        if !c.list {
            return Err(list_not_found(id));
        }
        Ok(c)
    }

    /// Writes a new list named `name` with members `lines` into `book`, in
    /// the format [`lists::new_list_format`] picks. A SOGo book whose server
    /// refuses SOGo's own list format (`403`, `415` or `422` for the `.vlf`)
    /// gets a vCard 4 group in the same book instead.
    async fn put_new_list(
        &self,
        book: &StoredCollection,
        name: String,
        lines: Vec<MemberLine>,
    ) -> Result<ListSave> {
        let format = lists::new_list_format(&book.public.href);
        let mut formats = vec![format];
        if format == ListFormat::Sogo {
            formats.push(ListFormat::VCard4);
        }
        let uid = edit::new_uid()?;
        let now = unix_now();
        let card_uid = uid.clone();
        let bodies = blocking(move || {
            formats
                .into_iter()
                .map(|f| lists::new_list(f, &card_uid, &name, &lines, now).map(|b| (f, b)))
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .await?;
        let bodies = match bodies {
            Ok(bodies) => bodies,
            Err(why) => return refusal(why),
        };
        if bodies.iter().any(|(_, b)| b.len() > MAX_CARD_BYTES) {
            return Ok(invalid(vec![edit::too_large()]));
        }
        let forms = bodies
            .into_iter()
            .map(|(f, body)| (list_href(&book.public.href, &uid, f.extension()), body))
            .collect();
        let (href, body, put) = self.put_new_card(book, forms).await?;
        if let Put::Changed(_) = put {
            // Something is at a new random address: never written over.
            return Err(Error::Busy(
                "Saving the list did not work; try again".into(),
            ));
        }
        Ok(no_undo(self.saved(book, &href, None, put, body).await?))
    }

    /// [`OwnerHandle::create_list`](crate::OwnerHandle::create_list).
    pub(crate) async fn create_list(
        &self,
        book: DavCollectionId,
        name: String,
        members: Vec<NewMember>,
    ) -> Result<ListSave> {
        let stored = self.contacts_book(book).await?;
        if stored.public.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let mut problems = check_name(&name);
        let lines = match self.member_lines(book, members).await? {
            Ok(lines) => lines,
            Err(found) => {
                problems.extend(found);
                Vec::new()
            }
        };
        if !problems.is_empty() {
            return Ok(invalid(problems));
        }
        self.put_new_list(&stored, name, lines).await
    }

    /// [`OwnerHandle::update_list`](crate::OwnerHandle::update_list).
    ///
    /// The change is applied to the version stored here and written only
    /// over it. With `revision`, that must be the stored version (else
    /// `Changed`, nothing written); a new name needs it.
    // One pass on purpose: checks, the write and the Undo row read in order.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn update_list(
        &self,
        id: DavItemId,
        revision: Option<String>,
        name: Option<String>,
        add: Vec<NewMember>,
        remove: Vec<String>,
    ) -> Result<ListSave> {
        let c = self.writable_list(id).await?;
        if c.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let mut problems = Vec::new();
        if let Some(name) = &name {
            problems.extend(check_name(name));
            if revision.is_none() {
                problems.push(problem(
                    "revision",
                    "required",
                    "Open the list again, then save.",
                ));
            }
        }
        if remove.len() > MAX_REMOVE_MEMBERS {
            problems.push(problem(
                "remove",
                "too_many",
                &format!("Remove up to {MAX_REMOVE_MEMBERS} members at once."),
            ));
        }
        if remove
            .iter()
            .any(|k| k.is_empty() || k.chars().count() > MAX_KEY_CHARS)
        {
            problems.push(problem(
                "remove",
                "invalid",
                "Open the list again, then save.",
            ));
        }
        let lines = match self.member_lines(c.book, add).await? {
            Ok(lines) => lines,
            Err(found) => {
                problems.extend(found);
                Vec::new()
            }
        };
        if !problems.is_empty() {
            return Ok(invalid(problems));
        }
        let Some(etag) = c.etag.clone() else {
            return Err(refused(NotEditable::NoVersion));
        };
        if revision.as_ref().is_some_and(|r| *r != etag) {
            return Ok(no_undo(ContactWrite::Changed {
                contact: self.contact(id).await.ok(),
                merged: None,
            }));
        }
        let change = ListChange {
            name,
            add: lines,
            remove,
        };
        let raw = c.raw.clone();
        let now = unix_now();
        let applied = match blocking(move || lists::apply_change(&raw, &change, now)).await? {
            Ok(applied) => applied,
            Err(why) => return refusal(why),
        };
        let body = match applied {
            Applied::Unchanged => {
                return Ok(no_undo(ContactWrite::Saved {
                    contact: self.contact(id).await?,
                    kept: true,
                    account: c.account,
                    book: c.book,
                }));
            }
            Applied::Changed(body) => body,
        };
        if body.len() > MAX_CARD_BYTES {
            return Ok(invalid(vec![edit::too_large()]));
        }
        let book = self.contacts_book(c.book).await?;
        let put = self
            .put_card(&book, &c.href, body.clone(), Condition::IfMatch(etag))
            .await?;
        if let Put::Gone = put {
            self.forget_card(&c).await?;
        }
        // Undo is kept only for the version this very write made, as the
        // server named it in its answer: without that `ETag`, or when the
        // list fetched again is already a newer version (someone else's
        // change landed in between), no Undo is offered, so Undo can never
        // write over someone else's change.
        let made = match &put {
            Put::Done { etag, .. } => etag.clone(),
            _ => None,
        };
        let write = self.saved(&book, &c.href, Some(c.id), put, body).await?;
        let undo = match (&write, made) {
            (
                ContactWrite::Saved {
                    contact,
                    kept: true,
                    ..
                },
                Some(made),
            ) if contact.revision.as_deref() == Some(made.as_str()) => {
                self.keep_undo(&c, made, now).await
            }
            _ => None,
        };
        Ok(ListSave { write, undo })
    }

    /// Keeps `c` as it was for Undo of the change that made version `made`
    /// (a failure only means no Undo is offered).
    async fn keep_undo(&self, c: &WritableContact, made: String, now: i64) -> Option<i64> {
        let owner = self.owner.clone();
        let before = c.clone();
        match self
            .db()
            .call(move |s| s.keep_list_undo(&owner, &before, &made, now))
            .await
        {
            Ok(id) => id,
            Err(e) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %c.account,
                    error = %e,
                    "a list change could not be kept for Undo"
                );
                None
            }
        }
    }

    /// [`OwnerHandle::undo_list_change`](crate::OwnerHandle::undo_list_change).
    ///
    /// Writes the list back as it was before the change, only over the
    /// version that change made (`If-Match`): changed since (here or on the
    /// server), nothing is written and the answer is `Changed`.
    pub(crate) async fn undo_list_change(&self, undo: i64) -> Result<ListSave> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let u = self
            .db()
            .read(move |s| s.list_undo(&owner, &visible, undo, now))
            .await?
            .ok_or(Error::NotFound {
                what: "list change",
                id: undo,
            })?;
        let drop_undo = async || {
            let (account, id) = (u.account, u.id);
            let _ = self
                .db()
                .call(move |s| s.remove_list_undo(account, id, now))
                .await;
        };
        let book = match self.contacts_book(u.book).await {
            Ok(book) if !book.public.read_only && book.host == u.host => book,
            _ => {
                drop_undo().await;
                return Ok(no_undo(ContactWrite::Gone));
            }
        };
        let owner = self.owner.clone();
        let key = path_key(&u.href);
        let item = self
            .db()
            .read(move |s| s.dav_item_id(&owner, u.book, &key))
            .await?;
        let Some(item) = item else {
            drop_undo().await;
            return Ok(no_undo(ContactWrite::Gone));
        };
        let c = self.writable(item).await?;
        if c.etag.as_deref() != Some(u.etag.as_str()) {
            drop_undo().await;
            return Ok(no_undo(ContactWrite::Changed {
                contact: self.contact(item).await.ok(),
                merged: None,
            }));
        }
        let put = self
            .put_card(
                &book,
                &u.href,
                u.raw.clone(),
                Condition::IfMatch(u.etag.clone()),
            )
            .await?;
        if let Put::Gone = put {
            self.forget_card(&c).await?;
        }
        let write = self
            .saved(&book, &u.href, Some(item), put, u.raw.clone())
            .await?;
        drop_undo().await;
        Ok(no_undo(write))
    }

    /// [`OwnerHandle::copy_list`](crate::OwnerHandle::copy_list).
    ///
    /// Decision 4: a list of any book (read-only ones too) copied into
    /// writable book `book` as a new list with the same name, its members as
    /// plain addresses (members without an address are left out).
    pub(crate) async fn copy_list(&self, id: DavItemId, book: DavCollectionId) -> Result<ListSave> {
        self.writable_list(id).await?;
        let target = self.contacts_book(book).await?;
        if target.public.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        let source = self.contact(id).await?;
        let members: Vec<MemberLine> = source
            .list
            .map_or_else(Vec::new, |l| l.members)
            .into_iter()
            .filter_map(|m| {
                m.address.map(|address| MemberLine::Address {
                    address,
                    name: m.name,
                })
            })
            .collect();
        let name = if source.summary.name.trim().is_empty() {
            "List".to_owned()
        } else {
            source.summary.name.clone()
        };
        let problems = check_name(&name);
        if !problems.is_empty() {
            return Ok(invalid(problems));
        }
        self.put_new_list(&target, name, members).await
    }

    /// [`OwnerHandle::contact_lists`](crate::OwnerHandle::contact_lists).
    pub(crate) async fn contact_lists(&self, id: DavItemId) -> Result<Vec<ListMembership>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.contact_lists(&owner, &visible, id))
            .await?
            .ok_or_else(|| contact_not_found(id))
    }
}
