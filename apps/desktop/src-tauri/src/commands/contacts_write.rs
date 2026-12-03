//! Contacts, round two: `mail_contact_create`, `mail_contact_update`,
//! `mail_contact_copy`, `mail_contacts_delete`, `mail_contacts_deleted`,
//! `mail_contacts_restore` and `mail_contacts_export`, the server's
//! `POST /mail/address-books/{bookId}/contacts`, `PUT /mail/contacts/{contactId}`,
//! `POST /mail/contacts/{contactId}/copy`, `POST /mail/contacts/delete`,
//! `GET /mail/contacts/deleted`, `POST /mail/contacts/deleted/restore` and
//! `POST /mail/contacts/export` (`crates/wemailit-server/src/api/contacts_write.rs`),
//! with the same wire shapes, order of checks and error mapping.
//!
//! Each command counts towards its window first (`contacts_write`, 60 a
//! minute, the server's `mail_contacts_write`; Recently Deleted towards
//! `contacts`), then needs the engine, then looks up the ids in its
//! arguments, and only then reads the `request` (the server's body). The
//! engine checks the rest: only writable address books, never over a newer
//! version, line by line, a copy kept 30 days under Recently Deleted.
//!
//! Export asks where to save with the native Save dialog
//! ([`SaveDialog`](super::attachments::SaveDialog)) and writes the file from
//! Rust: the window gets `{ saved, count }`, never a path. Names, addresses
//! and card text are never logged.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::contacts::edit::{AddressEntry, ContactFields, FieldEntry, FieldProblem};
use wemailit_core::contacts::vcard::{Birthday, Label, LabelKind};
use wemailit_core::contacts::{
    ContactWrite, DeleteOutcome, DeletedContact, ExportTarget, RestoreOutcome, MAX_DELETE,
    MAX_EXPORT, MAX_EXPORT_BYTES,
};
use wemailit_core::{DavCollectionId, DavItemId, ErrorCode as MailCode, MailError};

use super::attachments::{save_name, write_file, SaveDialog, WriteError, WRITE_CHUNK_BYTES};
use super::contacts::{contact_view, fields_view, ContactFieldsView, ContactView};
use super::error::{mail_error, CommandError, ErrorCode, FieldError};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::NoArgs;

/// The contacts change command names, in [`dispatch`] order.
pub const CONTACTS_WRITE_COMMANDS: &[&str] = &[
    "mail_contact_create",
    "mail_contact_update",
    "mail_contact_copy",
    "mail_contacts_delete",
    "mail_contacts_deleted",
    "mail_contacts_restore",
    "mail_contacts_export",
];

/// Largest arguments of `mail_contact_create` and `mail_contact_update`, in
/// bytes of JSON (the server's `MAX_CONTACT_BODY_BYTES`).
pub const MAX_CONTACT_ARGS_BYTES: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Arguments (the server's bodies, ids as numbers)
// ---------------------------------------------------------------------------

/// The label of an email address, phone number or postal address.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LabelRequest {
    /// `work`, `home`, `mobile`, `fax`, `other` or `custom`.
    pub kind: String,
    /// For `custom`: the card's own label.
    #[serde(default)]
    pub custom: Option<String>,
}

/// An email address or phone number.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryRequest {
    /// Its label.
    pub label: LabelRequest,
    /// The address or number.
    pub value: String,
}

/// A postal address.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddressRequest {
    /// Its label.
    pub label: LabelRequest,
    /// Street lines.
    #[serde(default)]
    pub street: String,
    /// City.
    #[serde(default)]
    pub locality: String,
    /// Region or state.
    #[serde(default)]
    pub region: String,
    /// Postal code.
    #[serde(default)]
    pub code: String,
    /// Country.
    #[serde(default)]
    pub country: String,
}

/// A birthday.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BirthdayRequest {
    /// Year, or none.
    #[serde(default)]
    pub year: Option<u16>,
    /// Month.
    pub month: u8,
    /// Day.
    pub day: u8,
}

/// The server's `ContactFieldsRequest`.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactFieldsRequest {
    /// Given name.
    #[serde(default)]
    pub given: String,
    /// Family name.
    #[serde(default)]
    pub family: String,
    /// Middle names.
    #[serde(default)]
    pub additional: String,
    /// Nickname.
    #[serde(default)]
    pub nickname: String,
    /// Company.
    #[serde(default)]
    pub company: String,
    /// Job title.
    #[serde(default)]
    pub title: String,
    /// Email addresses.
    #[serde(default)]
    pub emails: Vec<EntryRequest>,
    /// Phone numbers.
    #[serde(default)]
    pub phones: Vec<EntryRequest>,
    /// Postal addresses.
    #[serde(default)]
    pub addresses: Vec<AddressRequest>,
    /// Birthday.
    #[serde(default)]
    pub birthday: Option<BirthdayRequest>,
    /// Website.
    #[serde(default)]
    pub website: String,
    /// Notes.
    #[serde(default)]
    pub note: String,
}

fn label_of(label: LabelRequest) -> Label {
    let kind = LabelKind::parse(&label.kind);
    Label {
        kind,
        custom: if kind == LabelKind::Custom {
            label.custom
        } else {
            None
        },
    }
}

impl From<ContactFieldsRequest> for ContactFields {
    fn from(r: ContactFieldsRequest) -> Self {
        let entries = |list: Vec<EntryRequest>| {
            list.into_iter()
                .map(|e| FieldEntry {
                    label: label_of(e.label),
                    value: e.value,
                })
                .collect()
        };
        Self {
            given: r.given,
            family: r.family,
            additional: r.additional,
            nickname: r.nickname,
            company: r.company,
            title: r.title,
            emails: entries(r.emails),
            phones: entries(r.phones),
            addresses: r
                .addresses
                .into_iter()
                .map(|a| AddressEntry {
                    label: label_of(a.label),
                    street: a.street,
                    locality: a.locality,
                    region: a.region,
                    code: a.code,
                    country: a.country,
                })
                .collect(),
            birthday: r.birthday.map(|b| Birthday {
                year: b.year,
                month: b.month,
                day: b.day,
            }),
            website: r.website,
            note: r.note,
        }
    }
}

/// The server's `CreateContactRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateContactRequest {
    /// Its fields.
    pub fields: ContactFieldsRequest,
}

/// The server's `UpdateContactRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateContactRequest {
    /// The revision read.
    pub revision: String,
    /// The fields as read.
    pub base: ContactFieldsRequest,
    /// The fields as edited.
    pub fields: ContactFieldsRequest,
}

/// The server's `CopyContactRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopyContactRequest {
    /// Address book id.
    pub book_id: i64,
}

/// The server's `ContactIdsRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IdsRequest {
    /// 1 to 100 ids.
    pub ids: Vec<i64>,
}

/// The server's `ExportRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    /// Contact ids.
    #[serde(default)]
    pub ids: Option<Vec<i64>>,
    /// Address book id.
    #[serde(default)]
    pub book_id: Option<i64>,
}

/// `{ bookId, request }` of `mail_contact_create`; `request` is read after
/// the id is checked.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BookArgs {
    book_id: i64,
    request: Value,
}

/// `{ contactId, request }` of `mail_contact_update` and `mail_contact_copy`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContactRequestArgs {
    contact_id: i64,
    request: Value,
}

/// `{ request }` of `mail_contacts_delete`, `_restore` and `_export`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RequestArgs<T> {
    request: T,
}

// ---------------------------------------------------------------------------
// Views (the server's)
// ---------------------------------------------------------------------------

/// The server's `ContactSaveView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactSaveView {
    /// `saved`, `changed` or `gone`.
    pub outcome: &'static str,
    /// The contact as stored now (or, not kept, as written), or the newer
    /// version.
    pub contact: Option<ContactView>,
    /// Kept here.
    pub kept: bool,
    /// `changed`: the change merged onto the newer version.
    pub merged: Option<ContactFieldsView>,
}

/// One contact of a delete.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResultView {
    /// Contact id.
    pub id: String,
    /// `deleted`, `changed`, `gone`, `unavailable`, `not_tried` or
    /// `copy_not_kept`.
    pub outcome: &'static str,
    /// The copy under Recently Deleted, whenever one is kept.
    pub deleted_id: Option<String>,
}

/// The server's `DeleteResultsView`.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteResultsView {
    /// One per contact.
    pub results: Vec<DeleteResultView>,
}

/// One copy of a restore.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResultView {
    /// The copy's id.
    pub id: String,
    /// `restored`, `exists`, `book_gone`, `unavailable` or `not_tried`.
    pub outcome: &'static str,
    /// The contact's id.
    pub contact_id: Option<String>,
}

/// The server's `RestoreResultsView`.
#[derive(Debug, Clone, Serialize)]
pub struct RestoreResultsView {
    /// One per copy.
    pub results: Vec<RestoreResultView>,
}

/// A contact under Recently Deleted.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedContactView {
    /// The copy's id.
    pub id: String,
    /// The name it was listed with.
    pub name: String,
    /// Its first email address.
    pub email: Option<String>,
    /// The address book it was in.
    pub book_id: String,
    /// That book's name.
    pub book_name: String,
    /// Mail account id.
    pub account: String,
    /// When it was deleted (Unix seconds).
    pub deleted_at: i64,
    /// A contact list, not a person.
    pub list: bool,
    /// Part of a merge: undo it with `mail_merge_undo` (`null`: not part of one).
    pub merge_id: Option<String>,
    /// `true`: the kept contact as it was before the merge (Undo Merge only);
    /// `false`: a contact merged away (Restore, or Undo Merge).
    pub merge_kept: bool,
    /// A step of the merge is not done: offer Try Again (`mail_merge_finish`)
    /// beside Undo Merge.
    pub merge_unfinished: bool,
}

/// The server's `DeletedContactsView`.
#[derive(Debug, Clone, Serialize)]
pub struct DeletedContactsView {
    /// Newest first.
    pub items: Vec<DeletedContactView>,
}

/// What export ended with: the file is saved by the app itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExportSavedView {
    /// Written where the person chose (false: the Save dialog was
    /// cancelled; nothing was written).
    pub saved: bool,
    /// Cards in the file.
    pub count: u32,
    /// Stored cards left out because they are not UTF-8 text.
    pub skipped: u32,
}

// ---------------------------------------------------------------------------
// Errors and helpers
// ---------------------------------------------------------------------------

/// The server's `write_error`.
pub(super) fn write_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::Refused => CommandError::new(422, ErrorCode::MailActionRefused, &err.message),
        MailCode::Busy => CommandError::mail_busy(
            "The address book is being synced. Wait a moment and try again.",
        ),
        MailCode::TooLarge => CommandError::new(
            413,
            ErrorCode::PayloadTooLarge,
            "These contacts are more than WeMailIt exports at once.",
        ),
        MailCode::InvalidInput => CommandError::problem(
            "ids",
            "too_many",
            &format!("Choose 1 to {MAX_DELETE} contacts."),
        ),
        _ => mail_error(err),
    }
}

pub(super) fn invalid(problems: Vec<FieldProblem>) -> CommandError {
    CommandError::validation(
        problems
            .into_iter()
            .map(|p| FieldError {
                field: p.field,
                code: p.code.to_owned(),
                message: p.message,
            })
            .collect(),
    )
}

/// 1 to `max` positive ids (else the same `not_found` as an unknown one).
pub(super) fn ids_of(raw: &[i64], max: usize) -> Result<Vec<i64>, CommandError> {
    if raw.is_empty() || raw.len() > max {
        return Err(CommandError::problem(
            "ids",
            if raw.is_empty() {
                "required"
            } else {
                "too_many"
            },
            &format!("Choose 1 to {max} contacts."),
        ));
    }
    raw.iter().map(|v| id(*v)).collect()
}

fn save_view(write: ContactWrite) -> Result<ContactSaveView, CommandError> {
    Ok(match write {
        ContactWrite::Saved { contact, kept, .. } => {
            let mut view = contact_view(contact);
            if !kept && view.summary.id == "0" {
                // Not stored here: no id until the next sync.
                view.summary.id = String::new();
            }
            ContactSaveView {
                outcome: "saved",
                contact: Some(view),
                kept,
                merged: None,
            }
        }
        ContactWrite::Changed { contact, merged } => ContactSaveView {
            outcome: "changed",
            contact: contact.map(contact_view),
            kept: false,
            merged: merged.as_ref().map(fields_view),
        },
        ContactWrite::Gone => ContactSaveView {
            outcome: "gone",
            contact: None,
            kept: false,
            merged: None,
        },
        ContactWrite::Invalid(problems) => return Err(invalid(problems)),
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs contacts change command `name` (one of [`CONTACTS_WRITE_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_contact_create" => to_json(create(host, args).await),
        "mail_contact_update" => to_json(update(host, args).await),
        "mail_contact_copy" => to_json(copy(host, args).await),
        "mail_contacts_delete" => to_json(delete(host, args).await),
        "mail_contacts_deleted" => to_json(deleted(host, args).await),
        "mail_contacts_restore" => to_json(restore(host, args).await),
        "mail_contacts_export" => to_json(export(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn create(host: &MailHost, args: Value) -> Result<ContactSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: BookArgs = parse(args)?;
    let book = DavCollectionId(id(args.book_id)?);
    mail.check_address_book(book)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CreateContactRequest = parse(args.request)?;
    let write = mail
        .create_contact(book, request.fields.into())
        .await
        .map_err(|e| write_error(&e))?;
    save_view(write)
}

async fn update(host: &MailHost, args: Value) -> Result<ContactSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: ContactRequestArgs = parse(args)?;
    let contact = DavItemId(id(args.contact_id)?);
    mail.check_contact(contact)
        .await
        .map_err(|e| write_error(&e))?;
    let request: UpdateContactRequest = parse(args.request)?;
    if request.revision.is_empty() || request.revision.len() > 1024 {
        return Err(CommandError::problem(
            "revision",
            "invalid",
            "Open the contact again, then save.",
        ));
    }
    let write = mail
        .update_contact(
            contact,
            request.revision,
            request.base.into(),
            request.fields.into(),
        )
        .await
        .map_err(|e| write_error(&e))?;
    save_view(write)
}

async fn copy(host: &MailHost, args: Value) -> Result<ContactSaveView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: ContactRequestArgs = parse(args)?;
    let contact = DavItemId(id(args.contact_id)?);
    mail.check_contact(contact)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CopyContactRequest = parse(args.request)?;
    let book = DavCollectionId(id(request.book_id)?);
    let write = mail
        .copy_contact(contact, book)
        .await
        .map_err(|e| write_error(&e))?;
    save_view(write)
}

async fn delete(host: &MailHost, args: Value) -> Result<DeleteResultsView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs<IdsRequest> = parse(args)?;
    let ids = ids_of(&args.request.ids, MAX_DELETE)?;
    let results = mail
        .delete_contacts(ids.into_iter().map(DavItemId).collect())
        .await
        .map_err(|e| write_error(&e))?;
    Ok(DeleteResultsView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, deleted_id) = match r.outcome {
                    DeleteOutcome::Deleted { copy } => ("deleted", Some(copy.to_string())),
                    DeleteOutcome::Changed => ("changed", None),
                    DeleteOutcome::Gone { copy } => ("gone", copy.map(|c| c.to_string())),
                    DeleteOutcome::Unavailable { copy } => {
                        ("unavailable", copy.map(|c| c.to_string()))
                    }
                    DeleteOutcome::NotTried => ("not_tried", None),
                    DeleteOutcome::CopyNotKept => ("copy_not_kept", None),
                };
                DeleteResultView {
                    id: r.id.0.to_string(),
                    outcome,
                    deleted_id,
                }
            })
            .collect(),
    })
}

fn deleted_view(d: DeletedContact) -> DeletedContactView {
    DeletedContactView {
        id: d.id.to_string(),
        name: d.name,
        email: d.email,
        book_id: d.book.0.to_string(),
        book_name: d.book_name,
        account: d.account.0.to_string(),
        deleted_at: d.deleted_at,
        list: d.list,
        merge_id: d.merge.map(|m| m.merge.to_string()),
        merge_kept: d.merge.is_some_and(|m| m.kept),
        merge_unfinished: d.merge.is_some_and(|m| m.unfinished),
    }
}

async fn deleted(host: &MailHost, args: Value) -> Result<DeletedContactsView, CommandError> {
    host.hit_contacts()?;
    let mail = host.mail()?;
    let _: NoArgs = parse(args)?;
    let list = mail.deleted_contacts().await.map_err(|e| mail_error(&e))?;
    Ok(DeletedContactsView {
        items: list.into_iter().map(deleted_view).collect(),
    })
}

async fn restore(host: &MailHost, args: Value) -> Result<RestoreResultsView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs<IdsRequest> = parse(args)?;
    let ids = ids_of(&args.request.ids, MAX_DELETE)?;
    let results = mail
        .restore_contacts(ids)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(RestoreResultsView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, contact_id) = match r.outcome {
                    RestoreOutcome::Restored { contact } => {
                        ("restored", contact.map(|c| c.0.to_string()))
                    }
                    RestoreOutcome::Exists => ("exists", None),
                    RestoreOutcome::BookGone => ("book_gone", None),
                    RestoreOutcome::Unavailable => ("unavailable", None),
                    RestoreOutcome::NotTried => ("not_tried", None),
                };
                RestoreResultView {
                    id: r.id.to_string(),
                    outcome,
                    contact_id,
                }
            })
            .collect(),
    })
}

fn not_saved() -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        "The contacts could not be saved there. Choose another folder and try again.",
    )
}

async fn export(host: &MailHost, args: Value) -> Result<ExportSavedView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs<ExportRequest> = parse(args)?;
    let target = match (args.request.ids, args.request.book_id) {
        (Some(ids), None) => ExportTarget::Contacts(
            ids_of(&ids, MAX_EXPORT)?
                .into_iter()
                .map(DavItemId)
                .collect(),
        ),
        (None, Some(book)) => ExportTarget::Book(DavCollectionId(id(book)?)),
        _ => {
            return Err(CommandError::problem(
                "ids",
                "required",
                "Choose contacts or an address book to export.",
            ))
        }
    };
    let file = mail
        .export_contacts(target)
        .await
        .map_err(|e| write_error(&e))?;
    let (count, skipped) = (file.count, file.skipped);
    // The engine's name is already the file stem by the app's rule
    // (`export_file_stem`); `.vcf` is added here, as the web client does.
    let name = save_name(Some(&format!("{}.vcf", file.name)));
    let dialog: Arc<dyn SaveDialog> = host.save_dialog()?;
    let chosen = tokio::task::spawn_blocking(move || dialog.choose(&name))
        .await
        .map_err(|_| CommandError::internal())?;
    let Some(target) = chosen else {
        return Ok(ExportSavedView {
            saved: false,
            count,
            skipped,
        });
    };
    let policy = host.policy();
    let deadline = Instant::now() + policy.download_send_time;
    let guard = host.in_flight().start();
    let data = file.vcard.into_bytes();
    let written = tokio::task::spawn_blocking(move || {
        let _held = guard;
        write_file(
            &target,
            data.chunks(WRITE_CHUNK_BYTES).map(Ok::<_, WriteError>),
            MAX_EXPORT_BYTES,
            deadline,
        )
    })
    .await
    .map_err(|_| CommandError::internal())?;
    match written {
        Ok(_) => Ok(ExportSavedView {
            saved: true,
            count,
            skipped,
        }),
        Err(err) => {
            tracing::warn!(
                command = "mail_contacts_export",
                code = err.code(),
                "writing the contacts failed"
            );
            Err(not_saved())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_bounded_and_positive() {
        assert_eq!(ids_of(&[], 3).unwrap_err().status, 422);
        assert_eq!(ids_of(&[1, 2, 3, 4], 3).unwrap_err().status, 422);
        assert_eq!(ids_of(&[0], 3).unwrap_err().status, 404);
        assert_eq!(ids_of(&[7], 3).unwrap(), [7]);
    }

    #[test]
    fn a_custom_label_is_kept_only_for_custom() {
        let label = label_of(LabelRequest {
            kind: "work".into(),
            custom: Some("Studio".into()),
        });
        assert_eq!((label.kind, label.custom), (LabelKind::Work, None));
    }
}
