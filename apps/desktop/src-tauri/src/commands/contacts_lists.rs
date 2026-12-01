//! Contacts, round four: `mail_list_create`, `mail_list_update`,
//! `mail_list_copy`, `mail_list_undo` and `mail_contact_lists`, the server's
//! `POST /mail/address-books/{bookId}/lists`, `PUT /mail/lists/{listId}`,
//! `POST /mail/lists/{listId}/copy`, `POST /mail/list-changes/{changeId}/undo`
//! and `GET /mail/contacts/{contactId}/lists`
//! (`crates/wemailit-server/src/api/contacts_lists.rs`), with the same wire
//! shapes, order of checks and error mapping. Deleting a list is
//! `mail_contacts_delete` ([`super::contacts_write`]).
//!
//! Each command counts towards its window first (`contacts_write`, 60 a
//! minute; the lists of a contact towards `contacts`), then needs the
//! engine, then looks up the ids in its arguments, and only then reads the
//! `request` (the server's body). Names, addresses and card text are never
//! logged.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::contacts::edit::FieldProblem;
use wemailit_core::contacts::lists::{NewMember, MAX_ADD_MEMBERS, MAX_REMOVE_MEMBERS};
use wemailit_core::contacts::{ContactWrite, ListSave};
use wemailit_core::{DavCollectionId, DavItemId};

use super::contacts::{contact_view, summary_view, ContactSummaryView, ContactView};
use super::contacts_write::{invalid, write_error};
use super::error::{mail_error, CommandError};
use super::mail::{id, parse, to_json, MailHost};

/// The list command names, in [`dispatch`] order.
pub const LIST_COMMANDS: &[&str] = &[
    "mail_list_create",
    "mail_list_update",
    "mail_list_copy",
    "mail_list_undo",
    "mail_contact_lists",
];

/// Largest arguments of `mail_list_create` and `mail_list_update`, in bytes
/// of JSON (the server's `MAX_LIST_BODY_BYTES`).
pub const MAX_LIST_ARGS_BYTES: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// Arguments (the server's bodies, ids as numbers)
// ---------------------------------------------------------------------------

/// The server's `ListMemberRequest`: exactly one of `contactId` and
/// `address`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListMemberRequest {
    /// A contact id.
    #[serde(default)]
    pub contact_id: Option<i64>,
    /// A plain address.
    #[serde(default)]
    pub address: Option<String>,
    /// The name beside a plain address.
    #[serde(default)]
    pub name: Option<String>,
}

/// The server's `CreateListRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateListRequest {
    /// Its name.
    pub name: String,
    /// Its members.
    #[serde(default)]
    pub members: Vec<ListMemberRequest>,
}

/// The server's `UpdateListRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateListRequest {
    /// The revision read.
    #[serde(default)]
    pub revision: Option<String>,
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Members to add.
    #[serde(default)]
    pub add: Vec<ListMemberRequest>,
    /// Member keys to take out.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// The server's `CopyListRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopyListRequest {
    /// Address book id.
    pub book_id: i64,
}

/// `{ bookId, request }` of `mail_list_create`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BookArgs {
    book_id: i64,
    request: Value,
}

/// `{ listId, request }` of `mail_list_update` and `mail_list_copy`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListArgs {
    list_id: i64,
    request: Value,
}

/// `{ changeId }` of `mail_list_undo`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeArgs {
    change_id: i64,
}

/// `{ contactId }` of `mail_contact_lists`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContactArgs {
    contact_id: i64,
}

// ---------------------------------------------------------------------------
// Views (the server's)
// ---------------------------------------------------------------------------

/// The server's `ListSaveView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSaveView {
    /// `saved`, `changed` or `gone`.
    pub outcome: &'static str,
    /// The list as stored now, or the newer version.
    pub contact: Option<ContactView>,
    /// Kept here.
    pub kept: bool,
    /// A saved change: undo it with `mail_list_undo` within two minutes.
    pub undo_id: Option<String>,
}

/// The server's `ContactListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactListView {
    /// The list.
    pub list: ContactSummaryView,
    /// The contact's member key in it.
    pub member_key: Option<String>,
}

/// The server's `ContactListsView`.
#[derive(Debug, Clone, Serialize)]
pub struct ContactListsView {
    /// In name order.
    pub lists: Vec<ContactListView>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn problem(field: String, code: &'static str, message: &str) -> FieldProblem {
    FieldProblem {
        field,
        code,
        message: message.to_owned(),
    }
}

/// The server's `members_of`: a malformed contact id is the same
/// `not_found` as an unknown one.
fn members_of(list: Vec<ListMemberRequest>, field: &str) -> Result<Vec<NewMember>, CommandError> {
    if list.len() > MAX_ADD_MEMBERS {
        return Err(invalid(vec![problem(
            field.to_owned(),
            "too_many",
            &format!("Add up to {MAX_ADD_MEMBERS} members at once."),
        )]));
    }
    let mut out = Vec::with_capacity(list.len());
    let mut problems = Vec::new();
    for (i, m) in list.into_iter().enumerate() {
        match (m.contact_id, m.address) {
            (Some(contact), None) if m.name.is_none() => {
                out.push(NewMember::Contact(DavItemId(id(contact)?)));
            }
            (None, Some(address)) => out.push(NewMember::Address {
                address,
                name: m.name.unwrap_or_default(),
            }),
            _ => problems.push(problem(
                format!("{field}.{i}"),
                "invalid",
                "Give a contact or an address.",
            )),
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(invalid(problems))
    }
}

fn save_view(save: ListSave) -> Result<ListSaveView, CommandError> {
    let undo_id = save.undo.map(|id| id.to_string());
    Ok(match save.write {
        ContactWrite::Saved { contact, kept, .. } => {
            let mut view = contact_view(contact);
            if !kept && view.summary.id == "0" {
                // Not stored here: no id until the next sync.
                view.summary.id = String::new();
            }
            ListSaveView {
                outcome: "saved",
                contact: Some(view),
                kept,
                undo_id,
            }
        }
        ContactWrite::Changed { contact, .. } => ListSaveView {
            outcome: "changed",
            contact: contact.map(contact_view),
            kept: false,
            undo_id: None,
        },
        ContactWrite::Gone => ListSaveView {
            outcome: "gone",
            contact: None,
            kept: false,
            undo_id: None,
        },
        ContactWrite::Invalid(problems) => return Err(invalid(problems)),
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs list command `name` (one of [`LIST_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_list_create" => to_json(create(host, args).await),
        "mail_list_update" => to_json(update(host, args).await),
        "mail_list_copy" => to_json(copy(host, args).await),
        "mail_list_undo" => to_json(undo(host, args).await),
        "mail_contact_lists" => to_json(contact_lists(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn create(host: &MailHost, args: Value) -> Result<ListSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: BookArgs = parse(args)?;
    let book = DavCollectionId(id(args.book_id)?);
    mail.check_address_book(book)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CreateListRequest = parse(args.request)?;
    let members = members_of(request.members, "add")?;
    let save = mail
        .create_list(book, request.name, members)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(save)
}

async fn update(host: &MailHost, args: Value) -> Result<ListSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: ListArgs = parse(args)?;
    let list = DavItemId(id(args.list_id)?);
    mail.check_contact(list)
        .await
        .map_err(|e| write_error(&e))?;
    let request: UpdateListRequest = parse(args.request)?;
    if request
        .revision
        .as_ref()
        .is_some_and(|r| r.is_empty() || r.len() > 1024)
    {
        return Err(invalid(vec![problem(
            "revision".to_owned(),
            "invalid",
            "Open the list again, then save.",
        )]));
    }
    if request.remove.len() > MAX_REMOVE_MEMBERS {
        return Err(invalid(vec![problem(
            "remove".to_owned(),
            "too_many",
            &format!("Remove up to {MAX_REMOVE_MEMBERS} members at once."),
        )]));
    }
    let add = members_of(request.add, "add")?;
    let save = mail
        .update_list(list, request.revision, request.name, add, request.remove)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(save)
}

async fn copy(host: &MailHost, args: Value) -> Result<ListSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: ListArgs = parse(args)?;
    let list = DavItemId(id(args.list_id)?);
    mail.check_contact(list)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CopyListRequest = parse(args.request)?;
    let book = DavCollectionId(id(request.book_id)?);
    let save = mail
        .copy_list(list, book)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(save)
}

async fn undo(host: &MailHost, args: Value) -> Result<ListSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: ChangeArgs = parse(args)?;
    let change = id(args.change_id)?;
    let save = mail
        .undo_list_change(change)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(save)
}

async fn contact_lists(host: &MailHost, args: Value) -> Result<ContactListsView, CommandError> {
    host.hit_contacts()?;
    let mail = host.mail()?;
    let args: ContactArgs = parse(args)?;
    let contact = DavItemId(id(args.contact_id)?);
    let lists = mail
        .contact_lists(contact)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(ContactListsView {
        lists: lists
            .into_iter()
            .map(|m| ContactListView {
                list: summary_view(m.list),
                member_key: m.key,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(
        contact: Option<i64>,
        address: Option<&str>,
        name: Option<&str>,
    ) -> ListMemberRequest {
        ListMemberRequest {
            contact_id: contact,
            address: address.map(str::to_owned),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn a_member_is_a_contact_or_an_address() {
        let ok = members_of(
            vec![
                member(Some(7), None, None),
                member(None, Some("pat@example.org"), Some("Pat")),
            ],
            "add",
        )
        .unwrap();
        assert_eq!(ok[0], NewMember::Contact(DavItemId(7)));
        assert_eq!(
            members_of(vec![member(Some(7), Some("a@b.c"), None)], "add")
                .unwrap_err()
                .status,
            422
        );
        assert_eq!(
            members_of(vec![member(Some(0), None, None)], "add")
                .unwrap_err()
                .status,
            404
        );
        let many: Vec<_> = (0..=MAX_ADD_MEMBERS)
            .map(|_| member(None, Some("a@b.c"), None))
            .collect();
        assert_eq!(members_of(many, "add").unwrap_err().status, 422);
    }
}
