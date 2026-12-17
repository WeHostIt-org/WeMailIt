//! Contacts, round two: adding, changing, copying, deleting and restoring
//! contacts in the address books on each account's mail server, Recently
//! Deleted and export, under [`Access::Mail`](super::Access::Mail) like
//! every mail route (see [`super::contacts`]).
//!
//! # Rules
//!
//! - **Order.** Each request counts towards the person's
//!   `mail_contacts_write` rate limit first (Recently Deleted towards
//!   `mail_contacts`), then every id in the path is looked up, and only then
//!   is the body read: another person's contact or address book, a missing
//!   one and a malformed id all give the same `404`, whatever the body.
//! - **Only writable books.** Whether an address book can be changed is the
//!   mail server's answer stored at the last sync, never the client's word:
//!   a read-only one is `422 mail_action_refused`, and so is a card WeMailIt
//!   does not change (an old vCard version, one it cannot read safely).
//! - **Never over a newer version.** A change carries the `revision` it was
//!   made on; the mail server is asked to write only over that version, a
//!   new contact only where nothing is. Changed elsewhere is an outcome
//!   (`changed`) and nothing is written.
//! - **Line by line.** A change rewrites only the lines of the fields
//!   changed; everything else of the card stays byte for byte.
//! - **Deleting keeps a copy** under Recently Deleted for 30 days, so it can
//!   be restored. Nothing is ever deleted that was changed on the server
//!   since it was read.
//! - **Audit.** `mail.contact_created`, `mail.contact_changed` and
//!   `mail.contact_deleted` record the person, the account, the address
//!   book and counts, never a name, an address or anything else of a card.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    body::Bytes,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::contacts::edit::{AddressEntry, ContactFields, FieldEntry};
use wemailit_core::contacts::vcard::{Birthday, Label, LabelKind};
use wemailit_core::contacts::{
    ContactWrite, ContactsExport, DeleteOutcome, DeletedContact, ExportTarget, RestoreOutcome,
    MAX_DELETE, MAX_EXPORT,
};
use wemailit_core::{DavCollectionId, DavItemId, ErrorCode as MailCode, MailError};

use super::contacts::{contact_view, fields_view, id_of, json_body, ContactView, Counted};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{parse_json, payload_too_large, require_json};
use super::mail::{mail_error, MailAccess};

/// Largest body of a new or changed contact (`fields`, and `base` too).
pub const MAX_CONTACT_BODY_BYTES: usize = 256 * 1024;

/// Largest body of a copy (only `bookId`).
const MAX_COPY_BODY_BYTES: usize = 4 * 1024;

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// The label of an email address, phone number or postal address.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LabelRequest {
    /// `work`, `home`, `other` (email addresses and postal addresses);
    /// `mobile`, `work`, `home`, `fax`, `other` (phone numbers); or
    /// `custom` to keep the card's own label as it is.
    pub kind: String,
    /// For `custom`: the card's own label, unchanged.
    #[serde(default)]
    pub custom: Option<String>,
}

/// An email address or phone number.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryRequest {
    /// Its label.
    pub label: LabelRequest,
    /// The address or number (an empty one is left out).
    pub value: String,
}

/// A postal address.
#[derive(Debug, Clone, Deserialize, ToSchema)]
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

/// A birthday; the year is optional.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BirthdayRequest {
    /// Year (1900 to this year), or none.
    #[serde(default)]
    pub year: Option<u16>,
    /// Month, 1 to 12.
    pub month: u8,
    /// Day, 1 to 31 (and a day the month has).
    pub day: u8,
}

/// The fields of the contact editor. A field left out is empty.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactFieldsRequest {
    /// Given name (a contact needs a name, a company or an email address).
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
    /// Email addresses (at most 50).
    #[serde(default)]
    pub emails: Vec<EntryRequest>,
    /// Phone numbers (at most 50).
    #[serde(default)]
    pub phones: Vec<EntryRequest>,
    /// Postal addresses (at most 50).
    #[serde(default)]
    pub addresses: Vec<AddressRequest>,
    /// Birthday.
    #[serde(default)]
    pub birthday: Option<BirthdayRequest>,
    /// Website (`http` or `https`), or empty.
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

/// A new contact.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateContactRequest {
    /// Its fields.
    pub fields: ContactFieldsRequest,
}

/// A change to a contact: the fields as they were read (`base`) and as
/// edited (`fields`); only what differs is written.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateContactRequest {
    /// The `revision` of the contact as read.
    pub revision: String,
    /// The fields as read.
    pub base: ContactFieldsRequest,
    /// The fields as edited.
    pub fields: ContactFieldsRequest,
}

/// The address book to copy a contact into.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopyContactRequest {
    /// Address book id (a writable one).
    pub book_id: String,
}

/// Contacts, or copies under Recently Deleted, by id.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContactIdsRequest {
    /// 1 to 100 ids.
    pub ids: Vec<String>,
}

/// What to export: some contacts (`ids`, 1 to 500) or a whole address book
/// (`bookId`), not both.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    /// Contact ids.
    pub ids: Option<Vec<String>>,
    /// Address book id.
    pub book_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// How saving a contact ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SaveOutcomeName {
    /// Saved on the mail server.
    Saved,
    /// Changed on the mail server since it was read: nothing was written.
    /// `contact` is the newer version (when it could be fetched).
    Changed,
    /// The contact or its address book is no longer on the mail server.
    Gone,
}

/// What saving a contact (new, changed or copied) ended with.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactSaveView {
    /// Saved, changed elsewhere or gone.
    pub outcome: SaveOutcomeName,
    /// `saved`: the contact (never `null`): as stored now, or, when not
    /// `kept`, as written on the mail server (`editable` false,
    /// `notEditable` `not_kept`, `revision` and `fields` `null`;
    /// `summary.id` empty for a new or copied contact). `changed`: the
    /// newer version (`null` when it could not be read). `gone`: `null`.
    pub contact: Option<ContactView>,
    /// `saved`: false when it could not be stored here (storage limits):
    /// the next sync shows it. Never save it again: it is on the server.
    pub kept: bool,
    /// `changed` of a change: the change asked (`base` to `fields`) applied
    /// onto the newer version's `fields`, the way the server writes it. To
    /// apply it, send `{revision: contact.revision, base: contact.fields,
    /// fields: merged}`. `null` otherwise.
    pub merged: Option<super::contacts::ContactFieldsView>,
}

/// How deleting one contact ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeleteOutcomeName {
    /// Deleted; a copy is under Recently Deleted (`deletedId`).
    Deleted,
    /// Changed on the mail server since it was read: not deleted.
    Changed,
    /// Already gone from the mail server; the copy taken just before is
    /// kept (`deletedId`).
    Gone,
    /// The mail server could not be reached, refused the sign-in or did not
    /// answer: the delete may have happened, so a copy taken is kept
    /// (`deletedId`, when one was taken).
    Unavailable,
    /// Not tried: the mail server failed before it.
    NotTried,
    /// Not deleted: no copy could be kept under Recently Deleted (its
    /// limits are 1,000 copies and 64 MiB per account; copies of the same
    /// request are never dropped to make room).
    CopyNotKept,
}

/// One contact of a delete.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResultView {
    /// Contact id.
    pub id: String,
    /// How it ended.
    pub outcome: DeleteOutcomeName,
    /// Its copy under Recently Deleted (for Restore), whenever one is kept:
    /// `deleted`, and `gone` or `unavailable` when a copy was taken.
    pub deleted_id: Option<String>,
}

/// A delete, one entry per contact.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResultsView {
    /// In the order asked (each contact once).
    pub results: Vec<DeleteResultView>,
}

/// How restoring one copy ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOutcomeName {
    /// Put back in its address book.
    Restored,
    /// Something is at its place on the mail server already: the copy stays.
    Exists,
    /// Its address book is gone, or read-only now: the copy stays.
    BookGone,
    /// The mail server could not be reached or refused the sign-in.
    Unavailable,
    /// Not tried: the mail server failed before it.
    NotTried,
}

/// One copy of a restore.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResultView {
    /// The copy's id.
    pub id: String,
    /// How it ended.
    pub outcome: RestoreOutcomeName,
    /// `restored`: the contact's id (when it is kept here).
    pub contact_id: Option<String>,
}

/// A restore, one entry per copy.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResultsView {
    /// In the order asked (each copy once).
    pub results: Vec<RestoreResultView>,
}

/// A contact under Recently Deleted. Its text is the mail server's: show it
/// as text only.
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// When it was deleted (Unix seconds); kept 30 days.
    pub deleted_at: i64,
    /// A list (shown with a list mark); Restore puts it back with the same
    /// members.
    pub list: bool,
    /// Part of a merge: undo it with `POST /mail/contact-merges/{mergeId}/undo`
    /// (`null`: not part of one).
    pub merge_id: Option<String>,
    /// `true`: the kept contact as it was before the merge (offer Undo
    /// Merge only: Restore would find the contact there); `false`: a contact
    /// merged away (Restore, or Undo Merge for the whole merge).
    pub merge_kept: bool,
    /// `true`: a step of the merge is not done (it stopped, or its answer
    /// was lost): offer Try Again (`POST /mail/contact-merges/{mergeId}/finish`)
    /// beside Undo Merge.
    pub merge_unfinished: bool,
}

/// Recently Deleted.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeletedContactsView {
    /// Newest first.
    pub items: Vec<DeletedContactView>,
}

/// A vCard file of contacts.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactsExportView {
    /// A file name WITHOUT `.vcf` (add it): the contact's or address book's
    /// name, or `contacts`, already cleaned with the app's rule for names
    /// offered for saving (the desktop app uses the same).
    pub file_name: String,
    /// The cards as stored, one after another, byte for byte.
    pub vcard: String,
    /// Cards in it.
    pub count: u32,
    /// Stored cards left out because they are not UTF-8 text.
    pub skipped: u32,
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

// ---------------------------------------------------------------------------
// Errors and helpers
// ---------------------------------------------------------------------------

/// An engine error of a contacts change: a refusal is
/// `422 mail_action_refused` (the engine's fixed text), a running sync
/// `429 mail_busy`, too much to export `413 payload_too_large`.
pub(super) fn write_error(err: &MailError) -> AppError {
    match err.code {
        MailCode::Refused => AppError::Api {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: ApiError {
                code: ErrorCode::MailActionRefused,
                message: err.message.clone(),
                fields: None,
                retry_after_seconds: None,
            },
        },
        MailCode::Busy => {
            super::send::mail_busy("The address book is being synced. Wait a moment and try again.")
        }
        MailCode::TooLarge => AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            "These contacts are more than WeMailIt exports at once.",
        ),
        MailCode::InvalidInput => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "ids",
                "too_many",
                format!("Choose 1 to {MAX_DELETE} contacts."),
            );
            AppError::validation(e.into_vec())
        }
        _ => mail_error(err),
    }
}

/// Field problems as `422 validation_failed`.
pub(super) fn invalid(problems: Vec<wemailit_core::contacts::edit::FieldProblem>) -> AppError {
    let mut e = crate::settings::Errors::default();
    for p in problems {
        e.add(p.field, p.code, p.message);
    }
    AppError::validation(e.into_vec())
}

/// Reads a JSON object body of at most `limit` bytes as `T` (after the ids
/// were checked).
pub(super) async fn read_json<T: serde::de::DeserializeOwned>(
    req: Request,
    limit: usize,
) -> Result<Result<T, Response>, AppError> {
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let declared = super::send::content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(limit).unwrap_or(u64::MAX)) {
        return Err(payload_too_large());
    }
    let bytes = match super::send::read_body(body, limit, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(Err(*res)),
    };
    // Only a JSON object: serde would also read a struct from an array.
    let _: serde_json::Map<String, serde_json::Value> = parse_json(&bytes)?;
    Ok(Ok(parse_json(&bytes)?))
}

/// Ids from a body: each a positive number (else the same `404` as an
/// unknown one), 1 to `max` of them.
pub(super) fn ids_of(raw: &[String], max: usize) -> ApiResult<Vec<i64>> {
    if raw.is_empty() || raw.len() > max {
        let mut e = crate::settings::Errors::default();
        e.add(
            "ids",
            if raw.is_empty() {
                "required"
            } else {
                "too_many"
            },
            format!("Choose 1 to {max} contacts."),
        );
        return Err(AppError::validation(e.into_vec()));
    }
    raw.iter().map(|id| id_of(id)).collect()
}

/// A save outcome as its view, auditing a saved change as `action`.
async fn save_view(
    mail: &MailAccess,
    write: ContactWrite,
    action: &'static str,
    extra: serde_json::Value,
) -> ApiResult<Json<ContactSaveView>> {
    Ok(Json(match write {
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
            ContactSaveView {
                outcome: SaveOutcomeName::Saved,
                contact: Some(view),
                kept,
                merged: None,
            }
        }
        ContactWrite::Changed { contact, merged } => ContactSaveView {
            outcome: SaveOutcomeName::Changed,
            contact: contact.map(contact_view),
            kept: false,
            merged: merged.as_ref().map(fields_view),
        },
        ContactWrite::Gone => ContactSaveView {
            outcome: SaveOutcomeName::Gone,
            contact: None,
            kept: false,
            merged: None,
        },
        ContactWrite::Invalid(problems) => return Err(invalid(problems)),
    }))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Adds a contact to one of your address books on its mail server, as a
/// vCard 3.0 card, only where nothing is yet. Field problems are
/// `422 validation_failed` with the field's path (`emails.2.value`) and
/// nothing is written.
#[utoipa::path(
    post,
    path = "/mail/address-books/{bookId}/contacts",
    operation_id = "create_contact",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("bookId" = String, Path, description = "Address book id")),
    request_body = CreateContactRequest,
    responses(
        (status = 200, description = "Saved (`saved`), or the address book is gone (`gone`)", body = ContactSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such address book of yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 256 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: field problems (`required`, `email`, `phone`, `day_month`, `days_in_month`, `year`, `leap_day`, `website`, `too_long`, `too_many`, `control_characters`, `custom_label`, `card_too_large`); or `mail_action_refused`: the address book is read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy` (the account's contacts are being synced)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`: the contacts service could not be reached, refused the sign-in or answered unexpectedly", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn create_contact(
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
    let request: CreateContactRequest = match read_json(req, MAX_CONTACT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let write = mail
        .mail()
        .create_contact(book, request.fields.into())
        .await
        .map_err(|e| write_error(&e))?;
    Ok(save_view(
        &mail,
        write,
        "mail.contact_created",
        serde_json::json!({ "count": 1 }),
    )
    .await?
    .into_response())
}

/// Saves the changes to one contact on its mail server: only the lines of
/// the fields that differ between `base` and `fields` are rewritten, and
/// only over the version `revision` (else `changed`, and nothing is
/// written).
#[utoipa::path(
    put,
    path = "/mail/contacts/{contactId}",
    operation_id = "update_contact",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("contactId" = String, Path, description = "Contact id")),
    request_body = UpdateContactRequest,
    responses(
        (status = 200, description = "Saved (`saved`), changed on the server first (`changed`, nothing written) or gone (`gone`)", body = ContactSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 256 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: field problems (as for a new contact, and `not_editable`: a locked field changed; `company_units`: clearing a company with departments not shown), or `base` too large (`base.<path>`: `too_many`, `too_long`); or `mail_action_refused`: the address book is read-only, or the card is one WeMailIt does not change (see `notEditable`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy` (the account's contacts are being synced)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn update_contact(
    mail: MailAccess,
    Path(contact): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let id = DavItemId(id_of(&contact)?);
    mail.mail()
        .check_contact(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: UpdateContactRequest = match read_json(req, MAX_CONTACT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    if request.revision.is_empty() || request.revision.len() > 1024 {
        let mut e = crate::settings::Errors::default();
        e.add("revision", "invalid", "Open the contact again, then save.");
        return Err(AppError::validation(e.into_vec()));
    }
    let write = mail
        .mail()
        .update_contact(
            id,
            request.revision,
            request.base.into(),
            request.fields.into(),
        )
        .await
        .map_err(|e| write_error(&e))?;
    Ok(
        save_view(&mail, write, "mail.contact_changed", serde_json::json!({}))
            .await?
            .into_response(),
    )
}

/// Copies a contact (from any address book, read-only ones too) into one
/// of your writable address books, as a new contact.
#[utoipa::path(
    post,
    path = "/mail/contacts/{contactId}/copy",
    operation_id = "copy_contact",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("contactId" = String, Path, description = "Contact id")),
    request_body = CopyContactRequest,
    responses(
        (status = 200, description = "Saved (`saved`), or the address book is gone (`gone`)", body = ContactSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such contact or address book of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`mail_action_refused`: the address book is read-only, or the card cannot be read safely; or `validation_failed` (`card`, `card_too_large`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn copy_contact(
    mail: MailAccess,
    Path(contact): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let id = DavItemId(id_of(&contact)?);
    mail.mail()
        .check_contact(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CopyContactRequest = match read_json(req, MAX_COPY_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let book = DavCollectionId(id_of(&request.book_id)?);
    let write = mail
        .mail()
        .copy_contact(id, book)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(save_view(
        &mail,
        write,
        "mail.contact_created",
        serde_json::json!({ "count": 1, "copied": true }),
    )
    .await?
    .into_response())
}

/// Deletes contacts (1 to 100) on their mail servers, each only if it was
/// not changed there since it was read, keeping a copy of each under
/// Recently Deleted for 30 days. When any contact is unknown or in a
/// read-only address book, nothing is deleted. A list is deleted the same
/// way; its members are other contacts and stay as they are.
#[utoipa::path(
    post,
    path = "/mail/contacts/delete",
    operation_id = "delete_contacts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ContactIdsRequest,
    responses(
        (status = 200, description = "One entry per contact", body = DeleteResultsView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: a contact is not yours (nothing was deleted)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: no ids or more than 100 (`ids`); or `mail_action_refused`: a contact is in a read-only address book (nothing was deleted)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
    )
)]
pub async fn delete_contacts(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<DeleteResultsView>> {
    mail.count_contacts(Counted::Write)?;
    let request: ContactIdsRequest = json_body(&headers, &body)?;
    let ids = ids_of(&request.ids, MAX_DELETE)?;
    let results = mail
        .mail()
        .delete_contacts(ids.into_iter().map(DavItemId).collect())
        .await
        .map_err(|e| write_error(&e))?;
    // One audit entry per account with deletions (lists counted apart:
    // `mail.list_deleted`).
    let mut per_account: Vec<(wemailit_core::AccountId, bool, u32)> = Vec::new();
    for r in &results {
        if let DeleteOutcome::Deleted { .. } = r.outcome {
            match per_account
                .iter_mut()
                .find(|(a, l, _)| *a == r.account && *l == r.list)
            {
                Some((_, _, n)) => *n += 1,
                None => per_account.push((r.account, r.list, 1)),
            }
        }
    }
    for (account, list, count) in per_account {
        mail.audit_contacts(
            if list {
                "mail.list_deleted"
            } else {
                "mail.contact_deleted"
            },
            account,
            None,
            serde_json::json!({ "count": count }),
        )
        .await?;
    }
    Ok(Json(DeleteResultsView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, deleted_id) = match r.outcome {
                    DeleteOutcome::Deleted { copy } => {
                        (DeleteOutcomeName::Deleted, Some(copy.to_string()))
                    }
                    DeleteOutcome::Changed => (DeleteOutcomeName::Changed, None),
                    DeleteOutcome::Gone { copy } => {
                        (DeleteOutcomeName::Gone, copy.map(|c| c.to_string()))
                    }
                    DeleteOutcome::Unavailable { copy } => {
                        (DeleteOutcomeName::Unavailable, copy.map(|c| c.to_string()))
                    }
                    DeleteOutcome::NotTried => (DeleteOutcomeName::NotTried, None),
                    DeleteOutcome::CopyNotKept => (DeleteOutcomeName::CopyNotKept, None),
                };
                DeleteResultView {
                    id: r.id.0.to_string(),
                    outcome,
                    deleted_id,
                }
            })
            .collect(),
    }))
}

/// Recently Deleted: the contacts deleted in the last 30 days in the
/// accounts this sign-in opens, newest first. Nothing is asked of a mail
/// server.
#[utoipa::path(
    get,
    path = "/mail/contacts/deleted",
    operation_id = "deleted_contacts",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Recently Deleted", body = DeletedContactsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 contacts requests a minute)", body = ApiError),
    )
)]
pub async fn deleted_contacts(mail: MailAccess) -> ApiResult<Json<DeletedContactsView>> {
    mail.count_contacts(Counted::Read)?;
    let list = mail
        .mail()
        .deleted_contacts()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(DeletedContactsView {
        items: list.into_iter().map(deleted_view).collect(),
    }))
}

/// Puts contacts from Recently Deleted (1 to 100) back in their address
/// books, each only where nothing is at its place on the mail server.
#[utoipa::path(
    post,
    path = "/mail/contacts/deleted/restore",
    operation_id = "restore_contacts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ContactIdsRequest,
    responses(
        (status = 200, description = "One entry per copy", body = RestoreResultsView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: a copy is not yours or no longer kept (nothing was restored)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: no ids or more than 100 (`ids`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn restore_contacts(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<RestoreResultsView>> {
    mail.count_contacts(Counted::Write)?;
    let request: ContactIdsRequest = json_body(&headers, &body)?;
    let ids = ids_of(&request.ids, MAX_DELETE)?;
    let results = mail
        .mail()
        .restore_contacts(ids)
        .await
        .map_err(|e| write_error(&e))?;
    let mut per_book: Vec<(wemailit_core::AccountId, DavCollectionId, u32)> = Vec::new();
    for r in &results {
        if let RestoreOutcome::Restored { .. } = r.outcome {
            match per_book.iter_mut().find(|(_, b, _)| *b == r.book) {
                Some((_, _, n)) => *n += 1,
                None => per_book.push((r.account, r.book, 1)),
            }
        }
    }
    for (account, book, count) in per_book {
        mail.audit_contacts(
            "mail.contact_created",
            account,
            Some(book),
            serde_json::json!({ "count": count, "restored": true }),
        )
        .await?;
    }
    Ok(Json(RestoreResultsView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, contact_id) = match r.outcome {
                    RestoreOutcome::Restored { contact } => (
                        RestoreOutcomeName::Restored,
                        contact.map(|c| c.0.to_string()),
                    ),
                    RestoreOutcome::Exists => (RestoreOutcomeName::Exists, None),
                    RestoreOutcome::BookGone => (RestoreOutcomeName::BookGone, None),
                    RestoreOutcome::Unavailable => (RestoreOutcomeName::Unavailable, None),
                    RestoreOutcome::NotTried => (RestoreOutcomeName::NotTried, None),
                };
                RestoreResultView {
                    id: r.id.to_string(),
                    outcome,
                    contact_id,
                }
            })
            .collect(),
    }))
}

/// Exports some contacts (1 to 500) or a whole address book as one vCard
/// file: the cards as stored, one after another. Nothing is asked of a mail
/// server and nothing is changed.
#[utoipa::path(
    post,
    path = "/mail/contacts/export",
    operation_id = "export_contacts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ExportRequest,
    responses(
        (status = 200, description = "The file", body = ContactsExportView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: a contact or the address book is not yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: the cards are over 8 MiB together", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: neither or both of `ids` and `bookId`, or more than 500 ids", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes and exports a minute)", body = ApiError),
    )
)]
pub async fn export_contacts(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<ContactsExportView>> {
    mail.count_contacts(Counted::Write)?;
    let request: ExportRequest = json_body(&headers, &body)?;
    let target = match (request.ids, request.book_id) {
        (Some(ids), None) => ExportTarget::Contacts(
            ids_of(&ids, MAX_EXPORT)?
                .into_iter()
                .map(DavItemId)
                .collect(),
        ),
        (None, Some(book)) => ExportTarget::Book(DavCollectionId(id_of(&book)?)),
        _ => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "ids",
                "required",
                "Choose contacts or an address book to export.",
            );
            return Err(AppError::validation(e.into_vec()));
        }
    };
    let ContactsExport {
        name,
        vcard,
        count,
        skipped,
    } = mail
        .mail()
        .export_contacts(target)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(ContactsExportView {
        file_name: name,
        vcard,
        count,
        skipped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_keep_a_custom_text_only_for_custom() {
        let custom = label_of(LabelRequest {
            kind: "custom".into(),
            custom: Some("Studio".into()),
        });
        assert_eq!(custom.kind, LabelKind::Custom);
        assert_eq!(custom.custom.as_deref(), Some("Studio"));
        let work = label_of(LabelRequest {
            kind: "work".into(),
            custom: Some("Studio".into()),
        });
        assert_eq!((work.kind, work.custom), (LabelKind::Work, None));
        assert_eq!(
            label_of(LabelRequest {
                kind: "pager".into(),
                custom: None
            })
            .kind,
            LabelKind::Other
        );
    }

    #[test]
    fn ids_are_bounded_and_numbers() {
        assert!(ids_of(&[], 3).is_err());
        let four: Vec<String> = std::iter::repeat_n("1".to_owned(), 4).collect();
        assert!(ids_of(&four, 3).is_err());
        assert!(ids_of(&["x".into()], 3).is_err());
        assert_eq!(ids_of(&["7".into()], 3).unwrap(), [7]);
    }
}
