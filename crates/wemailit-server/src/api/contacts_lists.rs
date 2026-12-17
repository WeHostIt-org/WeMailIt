//! Contacts, round four: making and changing contact lists in the address
//! books on each account's mail server (`design/mockups/contact-lists-and-merge.html`,
//! decisions 1 to 7), under [`Access::Mail`](super::Access::Mail) like every
//! mail route. Deleting a list is `POST /mail/contacts/delete`
//! ([`super::contacts_write`]): a copy goes to Recently Deleted for 30 days
//! and its members stay.
//!
//! # Rules
//!
//! The rules of [`super::contacts_write`] hold: each request counts towards
//! `mail_contacts_write` (the lists of a contact towards `mail_contacts`)
//! first, then every id in the path is looked up (another person's list,
//! contact or address book, a missing one and a malformed id all give the
//! same `404`), and only then is the body read; only writable address books;
//! never over a newer version (`changed`, nothing written); line by line.
//!
//! - **Members** are contacts of the list's own address book or plain
//!   addresses; a contact of another book or a list is a field problem.
//! - **Limits:** 1,000 members a list, 500 added at once; a list past 1,000
//!   members can be renamed only.
//! - **Undo:** a saved change answers `undoId`, good for two minutes:
//!   `POST /mail/list-changes/{changeId}/undo` writes the list back as it
//!   was, only over the version the change made.
//! - **Audit.** `mail.list_created` (`count`, `members`, `copied`),
//!   `mail.list_changed` (`added`, `removed`, `renamed`, `undone`) and
//!   `mail.list_deleted` (`count`) record the person, the account, the
//!   address book and counts, never a name, an address or anything else of
//!   a card.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::contacts::edit::FieldProblem;
use wemailit_core::contacts::lists::{NewMember, MAX_ADD_MEMBERS, MAX_REMOVE_MEMBERS};
use wemailit_core::contacts::{ContactWrite, ListSave};
use wemailit_core::{DavCollectionId, DavItemId};

use super::contacts::{
    contact_view, id_of, summary_view, ContactSummaryView, ContactView, Counted,
};
use super::contacts_write::{invalid, read_json, write_error, SaveOutcomeName};
use super::error::{ApiError, ApiResult, AppError};
use super::mail::{mail_error, MailAccess};

/// Largest body of a new or changed list (500 members to add, 1,000 keys to
/// remove).
pub const MAX_LIST_BODY_BYTES: usize = 1024 * 1024;

/// Largest body of a list copy (only `bookId`).
const MAX_COPY_BODY_BYTES: usize = 4 * 1024;

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// A member to add: a contact of the list's own address book
/// (`contactId`), or a plain address (`address`, with an optional `name`
/// that only a SOGo list keeps). Exactly one of `contactId` and `address`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListMemberRequest {
    /// A contact id.
    #[serde(default)]
    pub contact_id: Option<String>,
    /// A plain address.
    #[serde(default)]
    pub address: Option<String>,
    /// The name beside a plain address.
    #[serde(default)]
    pub name: Option<String>,
}

/// A new list.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateListRequest {
    /// Its name (1 to 255 characters).
    pub name: String,
    /// Its members (at most 500).
    #[serde(default)]
    pub members: Vec<ListMemberRequest>,
}

/// A change to a list; each part optional. Written only over the version
/// stored, which must be `revision` when it is given (a new name needs it).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateListRequest {
    /// The `revision` of the list as read.
    #[serde(default)]
    pub revision: Option<String>,
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Members to add (at most 500; one already in the list is skipped).
    #[serde(default)]
    pub add: Vec<ListMemberRequest>,
    /// Members to take out, by their `key` (at most 1,000; an unknown key
    /// is ignored).
    #[serde(default)]
    pub remove: Vec<String>,
}

/// The address book to copy a list into.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopyListRequest {
    /// Address book id (a writable one).
    pub book_id: String,
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// What saving a list (new, changed, copied, or a change undone) ended
/// with.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListSaveView {
    /// Saved, changed elsewhere or gone.
    pub outcome: SaveOutcomeName,
    /// `saved`: the list as stored now (or, when not `kept`, as written);
    /// `changed`: the newer version (`null` when it could not be read);
    /// `gone`: `null`.
    pub contact: Option<ContactView>,
    /// `saved`: false when it could not be stored here (storage limits).
    pub kept: bool,
    /// `saved` change of a list: undo it with
    /// `POST /mail/list-changes/{changeId}/undo` within two minutes.
    pub undo_id: Option<String>,
}

/// A list of a contact's address book.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactListView {
    /// The list.
    pub list: ContactSummaryView,
    /// The contact's member key in it (`null`: not a member); name it in
    /// `remove` to take the contact out.
    pub member_key: Option<String>,
}

/// The lists of a contact's address book.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactListsView {
    /// In name order (at most 1,000).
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

/// The members asked, as the engine takes them: a malformed contact id is
/// the same `404` as an unknown one.
fn members_of(list: Vec<ListMemberRequest>, field: &str) -> ApiResult<Vec<NewMember>> {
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
            (Some(id), None) if m.name.is_none() => {
                out.push(NewMember::Contact(DavItemId(id_of(&id)?)));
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

/// A list save as its view, auditing a saved one as `action`.
async fn save_view(
    mail: &MailAccess,
    save: ListSave,
    action: &'static str,
    extra: serde_json::Value,
) -> ApiResult<Json<ListSaveView>> {
    let undo_id = save.undo.map(|id| id.to_string());
    Ok(Json(match save.write {
        ContactWrite::Saved {
            contact,
            kept,
            account,
            book,
        } => {
            mail.audit_contacts(action, account, Some(book), extra)
                .await?;
            let mut view = contact_view(contact);
            if !kept && view.summary.id == "0" {
                // Not stored here: no id until the next sync.
                view.summary.id = String::new();
            }
            ListSaveView {
                outcome: SaveOutcomeName::Saved,
                contact: Some(view),
                kept,
                undo_id,
            }
        }
        ContactWrite::Changed { contact, .. } => ListSaveView {
            outcome: SaveOutcomeName::Changed,
            contact: contact.map(contact_view),
            kept: false,
            undo_id: None,
        },
        ContactWrite::Gone => ListSaveView {
            outcome: SaveOutcomeName::Gone,
            contact: None,
            kept: false,
            undo_id: None,
        },
        ContactWrite::Invalid(problems) => return Err(invalid(problems)),
    }))
}

fn revision_problem() -> AppError {
    invalid(vec![problem(
        "revision".to_owned(),
        "invalid",
        "Open the list again, then save.",
    )])
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Makes a new list in one of your address books on its mail server, only
/// where nothing is yet: SOGo's own list format in a SOGo address book, a
/// vCard 4 group anywhere else. Members are contacts of that address book
/// or plain addresses.
#[utoipa::path(
    post,
    path = "/mail/address-books/{bookId}/lists",
    operation_id = "create_list",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("bookId" = String, Path, description = "Address book id")),
    request_body = CreateListRequest,
    responses(
        (status = 200, description = "Saved (`saved`), or the address book is gone (`gone`)", body = ListSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such address book, or a member contact, of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 1 MiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` (`required`, `too_long`, `control_characters`), `members` or `add.<n>` (`too_many`, `invalid`, `other_book`, `list`, `not_member`, `email`), `card_too_large`; or `mail_action_refused`: the address book is read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn create_list(
    mail: MailAccess,
    Path(book): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let book = DavCollectionId(id_of(&book)?);
    mail.mail()
        .check_address_book(book)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CreateListRequest = match read_json(req, MAX_LIST_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let members = members_of(request.members, "add")?;
    let count = members.len();
    let save = mail
        .mail()
        .create_list(book, request.name, members)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(save_view(
        &mail,
        save,
        "mail.list_created",
        serde_json::json!({ "count": 1, "members": count }),
    )
    .await?
    .into_response())
}

/// Changes a list on its mail server line by line: a new name, members
/// added and members taken out. Everything else of the card (members
/// WeMailIt cannot edit, fields it does not show) stays byte for byte.
#[utoipa::path(
    put,
    path = "/mail/lists/{listId}",
    operation_id = "update_list",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("listId" = String, Path, description = "The list's contact id")),
    request_body = UpdateListRequest,
    responses(
        (status = 200, description = "Saved (`saved`, with `undoId`), changed on the server first (`changed`, nothing written) or gone (`gone`)", body = ListSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such list, or a member contact, of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 1 MiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name`, `revision` (`required` with a new name, `invalid`), `add.<n>`, `remove` (`too_many`, `invalid`), `members` (`too_many`: past 1,000 members a list is renamed only), `card_too_large`; or `mail_action_refused`: the address book is read-only, or a list WeMailIt does not change", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn update_list(
    mail: MailAccess,
    Path(list): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let id = DavItemId(id_of(&list)?);
    mail.mail()
        .check_contact(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: UpdateListRequest = match read_json(req, MAX_LIST_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    if request
        .revision
        .as_ref()
        .is_some_and(|r| r.is_empty() || r.len() > 1024)
    {
        return Err(revision_problem());
    }
    if request.remove.len() > MAX_REMOVE_MEMBERS {
        return Err(invalid(vec![problem(
            "remove".to_owned(),
            "too_many",
            &format!("Remove up to {MAX_REMOVE_MEMBERS} members at once."),
        )]));
    }
    let add = members_of(request.add, "add")?;
    let extra = serde_json::json!({
        "added": add.len(),
        "removed": request.remove.len(),
        "renamed": request.name.is_some(),
    });
    let save = mail
        .mail()
        .update_list(id, request.revision, request.name, add, request.remove)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(save_view(&mail, save, "mail.list_changed", extra)
        .await?
        .into_response())
}

/// Undoes a change of a list (from `undoId`, within two minutes): the list
/// is written back as it was, only over the version the change made. When
/// it changed since, nothing is written (`changed`).
#[utoipa::path(
    post,
    path = "/mail/list-changes/{changeId}/undo",
    operation_id = "undo_list_change",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("changeId" = String, Path, description = "The `undoId` of the change")),
    responses(
        (status = 200, description = "Put back (`saved`), changed since (`changed`, nothing written) or gone (`gone`)", body = ListSaveView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such change of yours, or too old to undo", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn undo_list_change(
    mail: MailAccess,
    Path(change): Path<String>,
) -> ApiResult<Json<ListSaveView>> {
    mail.count_contacts(Counted::Write)?;
    let id = id_of(&change)?;
    let save = mail
        .mail()
        .undo_list_change(id)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(
        &mail,
        save,
        "mail.list_changed",
        serde_json::json!({ "undone": true }),
    )
    .await
}

/// Copies a list (from any address book, read-only ones too) into one of
/// your writable address books as a new list with the same name; its
/// members are copied as plain addresses.
#[utoipa::path(
    post,
    path = "/mail/lists/{listId}/copy",
    operation_id = "copy_list",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("listId" = String, Path, description = "The list's contact id")),
    request_body = CopyListRequest,
    responses(
        (status = 200, description = "Saved (`saved`), or the address book is gone (`gone`)", body = ListSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such list or address book of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`mail_action_refused`: the address book is read-only; or `validation_failed` (`card_too_large`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn copy_list(
    mail: MailAccess,
    Path(list): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let id = DavItemId(id_of(&list)?);
    mail.mail()
        .check_contact(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CopyListRequest = match read_json(req, MAX_COPY_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let book = DavCollectionId(id_of(&request.book_id)?);
    let save = mail
        .mail()
        .copy_list(id, book)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(save_view(
        &mail,
        save,
        "mail.list_created",
        serde_json::json!({ "count": 1, "copied": true }),
    )
    .await?
    .into_response())
}

/// The lists of a contact's address book, each saying whether the contact
/// is in it (for the card's Lists and Add To List). Nothing is asked of a
/// mail server.
#[utoipa::path(
    get,
    path = "/mail/contacts/{contactId}/lists",
    operation_id = "contact_lists",
    tag = "mail",
    security(("session" = [])),
    params(("contactId" = String, Path, description = "Contact id")),
    responses(
        (status = 200, description = "The lists", body = ContactListsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn contact_lists(
    mail: MailAccess,
    Path(contact): Path<String>,
) -> ApiResult<Json<ContactListsView>> {
    mail.count_contacts(Counted::Read)?;
    let id = DavItemId(id_of(&contact)?);
    let lists = mail
        .mail()
        .contact_lists(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ContactListsView {
        lists: lists
            .into_iter()
            .map(|m| ContactListView {
                list: summary_view(m.list),
                member_key: m.key,
            })
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(
        contact: Option<&str>,
        address: Option<&str>,
        name: Option<&str>,
    ) -> ListMemberRequest {
        ListMemberRequest {
            contact_id: contact.map(str::to_owned),
            address: address.map(str::to_owned),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn a_member_is_a_contact_or_an_address() {
        let ok = members_of(
            vec![
                member(Some("7"), None, None),
                member(None, Some("pat@example.org"), Some("Pat")),
            ],
            "add",
        )
        .unwrap();
        assert_eq!(ok[0], NewMember::Contact(DavItemId(7)));
        assert!(members_of(vec![member(Some("7"), Some("a@b.c"), None)], "add").is_err());
        assert!(members_of(vec![member(None, None, None)], "add").is_err());
        assert!(members_of(vec![member(Some("x"), None, None)], "add").is_err());
        let many: Vec<_> = (0..=MAX_ADD_MEMBERS)
            .map(|_| member(None, Some("a@b.c"), None))
            .collect();
        assert!(members_of(many, "add").is_err());
    }
}
