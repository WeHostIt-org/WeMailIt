//! Signatures and templates (design/mockups/signatures-templates.html,
//! decisions D1 to D29).
//!
//! Kept by WeMailIt in the person's mail store on this server (PostgreSQL,
//! D21, D24), never in a mail server folder and never in the browser. Same
//! access class and guard as the other mail routes
//! ([`Access::Mail`](super::Access::Mail)): the signed-in person's own lists
//! only, CSRF on every change. An id that is not the person's, unknown or
//! malformed gives the same `404 not_found`; an account in a default or a
//! template's For that is not one of theirs (or not one this session sees)
//! is `422` `accountId` `not_found`.
//!
//! Every text is cleaned here with the composer's own allow-list
//! (`wemailit_core::signatures::clean_html`, D12), whatever the browser did;
//! pictures are checked by their bytes (PNG, JPEG, GIF, WebP; never SVG),
//! their location and camera details removed, and never fetched from the
//! internet (D5). A template's files are kept within 5 files and 10 MB per
//! template and 100 MB per person (D23), and are only ever answered as
//! base64 inside JSON (`application/json`, `nosniff`), never served with
//! their own type.
//!
//! Changes count against the mail action rate limit (`mail_action`).
//! Remove keeps the item under Recently Removed for 30 days; then it is
//! deleted with its pictures or files (D26, the approved exception).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::signatures::{
    Cleaned, FileUpload, ItemRefusal, PictureUpload, SaveProblem, Signature, SignatureFormat,
    SignatureInput, SignatureSummary, Template, TemplateInput, MAX_SIGNATURES, MAX_SIGNATURE_CHARS,
    MAX_SIGNATURE_NAME_CHARS, MAX_SIGNATURE_PICTURES, MAX_SIGNATURE_PICTURE_BYTES,
    MAX_SIGNATURE_ROWS, MAX_TEMPLATES, MAX_TEMPLATE_BYTES, MAX_TEMPLATE_CHARS, MAX_TEMPLATE_FILES,
    MAX_TEMPLATE_NAME_CHARS, MAX_TEMPLATE_ROWS, MAX_TEMPLATE_STORAGE_BYTES,
    RECENTLY_REMOVED_SECONDS,
};
use wemailit_core::AccountId;

use super::error::{ApiError, ApiResult, AppError};
use super::extract::{parse_json, require_json};
use super::mail::{mail_error, not_found, parse_id, MailAccess};
use super::send::{content_length, read_body};

/// Largest body of a signature create or save: 512 KB of pictures as
/// base64 and the HTML.
pub const MAX_SIGNATURE_BODY_BYTES: usize = 1024 * 1024 + 256 * 1024;

/// Largest body of a template create or save: 10 MB of files as base64 and
/// the HTML.
pub const MAX_TEMPLATE_BODY_BYTES: usize = 15 * 1024 * 1024;

/// Formatted or Plain Text Only (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignatureFormatView {
    /// HTML; the plain text version is made from it.
    Rich,
    /// The text as typed.
    Plain,
}

impl From<SignatureFormat> for SignatureFormatView {
    fn from(f: SignatureFormat) -> Self {
        match f {
            SignatureFormat::Rich => Self::Rich,
            SignatureFormat::Plain => Self::Plain,
        }
    }
}

impl From<SignatureFormatView> for SignatureFormat {
    fn from(f: SignatureFormatView) -> Self {
        match f {
            SignatureFormatView::Rich => Self::Rich,
            SignatureFormatView::Plain => Self::Plain,
        }
    }
}

/// One signature as the list shows it (no picture bytes).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureView {
    /// Its id.
    pub id: String,
    /// Its name (only the person sees it).
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormatView,
    /// The cleaned HTML (`rich`) or the text (`plain`). Pictures are shown
    /// by `cid:`, their bytes from `GET /mail/signatures/{signatureId}`.
    pub body: String,
    /// How many pictures it has.
    pub picture_count: usize,
    /// Their bytes together.
    pub picture_bytes: usize,
    /// When it last changed (Unix seconds).
    pub updated_at: i64,
    /// When it was removed (Recently Removed), or null.
    pub removed_at: Option<i64>,
    /// Until when a removed one can be restored, or null.
    pub restore_until: Option<i64>,
}

impl From<&SignatureSummary> for SignatureView {
    fn from(s: &SignatureSummary) -> Self {
        Self {
            id: s.id.to_string(),
            name: s.name.clone(),
            format: s.format.into(),
            body: s.body.clone(),
            picture_count: s.picture_count,
            picture_bytes: s.picture_bytes,
            updated_at: s.updated_at,
            removed_at: s.removed_at,
            restore_until: s.removed_at.map(|at| at + RECENTLY_REMOVED_SECONDS),
        }
    }
}

/// A picture kept inside a signature.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignaturePictureView {
    /// Its Content-ID, as the HTML shows it (`cid:…`).
    pub content_id: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`, by its bytes.
    pub content_type: String,
    /// Its file name.
    pub filename: String,
    /// Its size in bytes.
    pub size: usize,
    /// Its bytes (details removed), standard base64.
    pub content_base64: String,
}

/// One signature with its pictures.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureFullView {
    /// As the list has it.
    #[serde(flatten)]
    pub summary: SignatureView,
    /// Its pictures.
    pub pictures: Vec<SignaturePictureView>,
}

fn full_view(s: &Signature) -> SignatureFullView {
    let summary = SignatureSummary {
        id: s.id,
        name: s.name.clone(),
        format: s.format,
        body: s.body.clone(),
        picture_count: s.pictures.len(),
        picture_bytes: s.pictures.iter().map(|p| p.data.len()).sum(),
        updated_at: s.updated_at,
        removed_at: s.removed_at,
    };
    SignatureFullView {
        summary: SignatureView::from(&summary),
        pictures: s
            .pictures
            .iter()
            .map(|p| SignaturePictureView {
                content_id: p.content_id.clone(),
                content_type: p.content_type.clone(),
                filename: p.filename.clone(),
                size: p.data.len(),
                content_base64: base64::engine::general_purpose::STANDARD.encode(&p.data),
            })
            .collect(),
    }
}

/// The two defaults of one account (D2). Null is No Signature.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureDefaultsView {
    /// The account.
    pub account_id: String,
    /// The signature of new messages, or null.
    pub new_messages: Option<String>,
    /// The signature of replies and forwards, or null.
    pub replies: Option<String>,
}

/// Settings → Signatures.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureListView {
    /// The signatures by name, then those removed in the last 30 days, the
    /// latest removal first.
    pub signatures: Vec<SignatureView>,
    /// Each account of this session, with its defaults.
    pub defaults: Vec<SignatureDefaultsView>,
    /// Put "-- " above the plain text signature (D7).
    pub dash_line: bool,
    /// The most signatures (50).
    pub max_signatures: usize,
    /// The longest name (60).
    pub max_name_length: usize,
    /// The most characters of text (10,000).
    pub max_characters: usize,
    /// The most pictures (3).
    pub max_pictures: usize,
    /// The most bytes of pictures together (512 KB).
    pub max_picture_bytes: usize,
}

/// What the cleaning removed (D12), for the note.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CleanedView {
    /// Pictures by web address left out (never fetched).
    pub remote_pictures: usize,
    /// Other formatting or parts removed.
    pub other: bool,
}

impl From<Cleaned> for CleanedView {
    fn from(c: Cleaned) -> Self {
        Self {
            remote_pictures: c.remote_pictures,
            other: c.other,
        }
    }
}

/// A signature created or saved.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureSavedView {
    /// The signature now.
    pub signature: SignatureFullView,
    /// What the cleaning removed.
    pub cleaned: CleanedView,
}

/// A signature removed or restored.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureChangeView {
    /// The signature now.
    pub signature: SignatureView,
}

/// A picture of a signature or a template's text, as sent.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PictureInputView {
    /// Its Content-ID: 32 lowercase hex digits, `@wemailit`.
    pub content_id: String,
    /// Its file name.
    pub filename: String,
    /// Its bytes, standard base64.
    pub content_base64: String,
}

/// The body of `POST /mail/signatures` and `PUT /mail/signatures/{signatureId}`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureRequest {
    /// Its name (1 to 60 characters, unique ignoring case).
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormatView,
    /// HTML (`rich`; cleaned here) or text (`plain`).
    pub body: String,
    /// Every picture the HTML shows (at most 3, 512 KB together).
    #[serde(default)]
    pub pictures: Vec<PictureInputView>,
}

/// The body of `PUT /mail/signature-defaults`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureDefaultsRequest {
    /// The account.
    pub account_id: String,
    /// The signature of new messages, or null for No Signature.
    #[serde(default)]
    pub new_messages: Option<String>,
    /// The signature of replies and forwards, or null for No Signature.
    #[serde(default)]
    pub replies: Option<String>,
}

/// The body of `PUT /mail/signature-settings`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureSettingsRequest {
    /// Put "-- " above the plain text signature.
    pub dash_line: bool,
}

/// The "-- " setting.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureSettingsView {
    /// Put "-- " above the plain text signature.
    pub dash_line: bool,
}

/// A file or a picture of a template.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateFileView {
    /// Its id.
    pub id: String,
    /// Its file name.
    pub filename: String,
    /// Its type.
    pub content_type: String,
    /// Its size in bytes.
    pub size: usize,
    /// A picture of the text: its Content-ID; null for an attachment.
    pub content_id: Option<String>,
}

/// One template.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateView {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Shown only when writing from this account; null: all accounts.
    pub account_id: Option<String>,
    /// Its subject, or empty.
    pub subject: String,
    /// The cleaned HTML; placeholders are the words "[First Name]",
    /// "[Full Name]", "[My Name]" and "[Today]".
    pub html: String,
    /// Its files and pictures.
    pub files: Vec<TemplateFileView>,
    /// When it last changed.
    pub updated_at: i64,
    /// When it was removed, or null.
    pub removed_at: Option<i64>,
    /// Until when a removed one can be restored, or null.
    pub restore_until: Option<i64>,
}

fn template_view(t: &Template) -> TemplateView {
    TemplateView {
        id: t.id.to_string(),
        name: t.name.clone(),
        account_id: t.account.map(|a| a.0.to_string()),
        subject: t.subject.clone(),
        html: t.html.clone(),
        files: t
            .files
            .iter()
            .map(|f| TemplateFileView {
                id: f.id.to_string(),
                filename: f.filename.clone(),
                content_type: f.content_type.clone(),
                size: f.size,
                content_id: f.content_id.clone(),
            })
            .collect(),
        updated_at: t.updated_at,
        removed_at: t.removed_at,
        restore_until: t.removed_at.map(|at| at + RECENTLY_REMOVED_SECONDS),
    }
}

/// Settings → Templates.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateListView {
    /// The templates by name, then those removed in the last 30 days.
    pub templates: Vec<TemplateView>,
    /// Bytes of all the person's template files, removed ones included.
    pub file_bytes: u64,
    /// The most templates (200).
    pub max_templates: usize,
    /// The longest name (80).
    pub max_name_length: usize,
    /// The most characters of text (50,000).
    pub max_characters: usize,
    /// The most files per template (5).
    pub max_files: usize,
    /// The most bytes of files per template (10 MB).
    pub max_bytes: usize,
    /// The most bytes of files per person (100 MB).
    pub max_storage_bytes: u64,
}

/// A template created or saved.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSavedView {
    /// The template now.
    pub template: TemplateView,
    /// What the cleaning removed.
    pub cleaned: CleanedView,
}

/// A template removed or restored.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateChangeView {
    /// The template now.
    pub template: TemplateView,
}

/// A new file or picture of a template, as sent.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateFileInputView {
    /// Its file name.
    pub filename: String,
    /// Its type as the computer gave it (only a `type/subtype` is kept).
    #[serde(default)]
    pub content_type: String,
    /// A picture of the text: its Content-ID (its bytes decide its type).
    #[serde(default)]
    pub content_id: Option<String>,
    /// Its bytes, standard base64.
    pub content_base64: String,
}

/// The body of `POST /mail/templates` and `PUT /mail/templates/{templateId}`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateRequest {
    /// Its name (1 to 80 characters, unique ignoring case).
    pub name: String,
    /// For one account (D19), or null for all.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Its subject (may be empty).
    #[serde(default)]
    pub subject: String,
    /// Its HTML (cleaned here).
    pub html: String,
    /// The saved template's files and pictures to keep, by id.
    #[serde(default)]
    pub kept_files: Vec<String>,
    /// New files and pictures.
    #[serde(default)]
    pub files: Vec<TemplateFileInputView>,
}

/// A template file's bytes, for the composer to attach (never served with
/// its own type).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateFileContentView {
    /// Its file name.
    pub filename: String,
    /// Its type.
    pub content_type: String,
    /// A picture of the text: its Content-ID.
    pub content_id: Option<String>,
    /// Its bytes, standard base64.
    pub content_base64: String,
}

fn problem(field: &str, code: &str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

fn refusal(r: ItemRefusal, what: &str, max: usize, rows: usize) -> AppError {
    match r {
        ItemRefusal::Full => problem(
            "name",
            "too_many",
            &format!("You have {max} {what}s, the most there can be. Remove one first."),
        ),
        ItemRefusal::TooManyRows => problem(
            "name",
            "too_many_kept",
            &format!(
                "You have made {rows} {what}s in the last 30 days, counting the ones you removed. Restore one under Recently Removed, or wait until removed ones are forgotten."
            ),
        ),
        ItemRefusal::NameTaken(existing) => problem(
            "name",
            "taken",
            &format!("You already have a {what} called {existing} (upper and lower case do not count)."),
        ),
        ItemRefusal::NotFound => not_found(),
        ItemRefusal::StorageFull(used) => problem(
            "files",
            "storage_full",
            &format!(
                "Your templates' files can take {} MB together; {} KB are used. Remove a file or a template first.",
                MAX_TEMPLATE_STORAGE_BYTES / (1024 * 1024),
                used.div_ceil(1024)
            ),
        ),
        ItemRefusal::FileNotFound(i) => problem(
            &format!("keptFiles[{i}]"),
            "not_found",
            "This file is no longer part of the template.",
        ),
        ItemRefusal::AccountNotFound => {
            problem("accountId", "not_found", "That account was not found.")
        }
    }
}

fn save_problem(p: SaveProblem, what: &str, max: usize, rows: usize) -> AppError {
    match p {
        SaveProblem::Invalid(fields) => {
            let mut e = crate::settings::Errors::default();
            for f in fields {
                e.add(&f.field, f.code, &f.message);
            }
            AppError::validation(e.into_vec())
        }
        SaveProblem::Refused(r) => refusal(r, what, max, rows),
    }
}

fn signature_refusal(r: ItemRefusal) -> AppError {
    refusal(r, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS)
}

fn template_refusal(r: ItemRefusal) -> AppError {
    refusal(r, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS)
}

fn decode(field: &str, text: &str, limit: usize) -> ApiResult<Vec<u8>> {
    if text.len() / 4 * 3 > limit.saturating_add(3) {
        return Err(problem(field, "too_large", "This file is too large."));
    }
    base64::engine::general_purpose::STANDARD
        .decode(text.as_bytes())
        .map_err(|_| problem(field, "invalid", "The file is not valid base64."))
}

fn account_id(raw: &str) -> ApiResult<AccountId> {
    parse_id(raw)
        .map(AccountId)
        .map_err(|_| problem("accountId", "not_found", "That account was not found."))
}

/// A signature id of the request: one that is not a number is not found.
fn signature_id(raw: &str) -> ApiResult<i64> {
    parse_id(raw)
}

/// An optional signature id of a default: one that is not a number is
/// answered like another person's.
fn default_id(raw: Option<&str>, field: &str) -> ApiResult<Option<i64>> {
    raw.map(|r| {
        parse_id(r).map_err(|_| problem(field, "not_found", "That signature was not found."))
    })
    .transpose()
}

async fn body_of<T: serde::de::DeserializeOwned>(
    req: Request,
    limit: usize,
) -> Result<T, Box<Response>> {
    let (parts, body) = req.into_parts();
    if let Err(e) = require_json(&parts.headers) {
        return Err(Box::new(e.into_response()));
    }
    let bytes = match read_body(body, limit, content_length(&parts.headers)).await {
        Ok(b) => b,
        Err(res) => return Err(res),
    };
    parse_json(&bytes).map_err(|e| Box::new(e.into_response()))
}

fn signature_input(body: SignatureRequest) -> ApiResult<SignatureInput> {
    let mut pictures = Vec::with_capacity(body.pictures.len());
    if body.pictures.len() > MAX_SIGNATURE_PICTURES {
        return Err(problem(
            "pictures",
            "too_many",
            &format!("A signature can have at most {MAX_SIGNATURE_PICTURES} pictures."),
        ));
    }
    for (i, p) in body.pictures.into_iter().enumerate() {
        pictures.push(PictureUpload {
            data: decode(
                &format!("pictures[{i}]"),
                &p.content_base64,
                MAX_SIGNATURE_PICTURE_BYTES,
            )?,
            content_id: p.content_id,
            filename: p.filename,
        });
    }
    Ok(SignatureInput {
        name: body.name,
        format: body.format.into(),
        body: body.body,
        pictures,
    })
}

fn template_input(body: TemplateRequest) -> ApiResult<TemplateInput> {
    let account = body.account_id.as_deref().map(account_id).transpose()?;
    let mut kept = Vec::with_capacity(body.kept_files.len());
    for (i, k) in body.kept_files.iter().enumerate() {
        kept.push(parse_id(k).map_err(|_| {
            problem(
                &format!("keptFiles[{i}]"),
                "not_found",
                "This file is no longer part of the template.",
            )
        })?);
    }
    let mut files = Vec::with_capacity(body.files.len());
    let mut total = 0usize;
    for (i, f) in body.files.into_iter().enumerate() {
        let data = decode(
            &format!("files[{i}]"),
            &f.content_base64,
            MAX_TEMPLATE_BYTES,
        )?;
        total = total.saturating_add(data.len());
        if total > MAX_TEMPLATE_BYTES {
            return Err(problem(
                "files",
                "too_large",
                &format!(
                    "A template's files can be {} MB together.",
                    MAX_TEMPLATE_BYTES / (1024 * 1024)
                ),
            ));
        }
        files.push(FileUpload {
            filename: f.filename,
            content_type: f.content_type,
            content_id: f.content_id,
            data,
        });
    }
    Ok(TemplateInput {
        name: body.name,
        account,
        subject: body.subject,
        html: body.html,
        kept_files: kept,
        files,
    })
}

async fn list_view(mail: &MailAccess) -> ApiResult<SignatureListView> {
    let list = mail
        .mail()
        .signature_list()
        .await
        .map_err(|e| mail_error(&e))?;
    let id = |v: Option<i64>| v.map(|v| v.to_string());
    Ok(SignatureListView {
        signatures: list.signatures.iter().map(SignatureView::from).collect(),
        defaults: list
            .defaults
            .iter()
            .map(|d| SignatureDefaultsView {
                account_id: d.account.0.to_string(),
                new_messages: id(d.new_messages),
                replies: id(d.replies),
            })
            .collect(),
        dash_line: list.dash_line,
        max_signatures: MAX_SIGNATURES,
        max_name_length: MAX_SIGNATURE_NAME_CHARS,
        max_characters: MAX_SIGNATURE_CHARS,
        max_pictures: MAX_SIGNATURE_PICTURES,
        max_picture_bytes: MAX_SIGNATURE_PICTURE_BYTES,
    })
}

/// The person's signatures, the defaults of each account and the "-- "
/// setting.
#[utoipa::path(
    get,
    path = "/mail/signatures",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The signatures", body = SignatureListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin", body = ApiError),
    )
)]
pub async fn list_signatures(mail: MailAccess) -> ApiResult<Json<SignatureListView>> {
    Ok(Json(list_view(&mail).await?))
}

/// One signature with its pictures (listed, or removed in the last 30 days).
#[utoipa::path(
    get,
    path = "/mail/signatures/{signatureId}",
    tag = "mail",
    security(("session" = [])),
    params(("signatureId" = String, Path, description = "Signature id")),
    responses(
        (status = 200, description = "The signature", body = SignatureFullView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such signature of yours", body = ApiError),
    )
)]
pub async fn get_signature(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<SignatureFullView>> {
    let id = signature_id(&id)?;
    let s = mail
        .mail()
        .signature(id)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(not_found)?;
    Ok(Json(full_view(&s)))
}

/// Creates a signature: its HTML cleaned with the composer's allow-list and
/// its pictures checked by their bytes, details removed (D5, D12, D13).
#[utoipa::path(
    post,
    path = "/mail/signatures",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SignatureRequest,
    responses(
        (status = 200, description = "Created", body = SignatureSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` (`required`, `too_long`, `invalid`, `taken`, `too_many`, `too_many_kept`), `body` `too_long`, `pictures` or `pictures[i]` (`too_many`, `too_large`, `not_allowed`, `not_in_text`, `details_not_removed`, `invalid`, `duplicate`)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn create_signature(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_action()?;
    let body: SignatureRequest = match body_of(req, MAX_SIGNATURE_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let input = signature_input(body)?;
    let saved = mail
        .mail()
        .create_signature(input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS))?;
    Ok(Json(SignatureSavedView {
        signature: full_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
    .into_response())
}

/// Saves a signature (its pictures replaced by the ones sent). Open
/// messages and drafts keep the copy they hold (D11).
#[utoipa::path(
    put,
    path = "/mail/signatures/{signatureId}",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("signatureId" = String, Path, description = "Signature id")),
    request_body = SignatureRequest,
    responses(
        (status = 200, description = "Saved", body = SignatureSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such signature of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: as for `POST /mail/signatures`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn save_signature(
    mail: MailAccess,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_action()?;
    let id = signature_id(&id)?;
    // The signature first, so every caller without it gets the same answer.
    let listed = mail
        .mail()
        .signature(id)
        .await
        .map_err(|e| mail_error(&e))?
        .is_some_and(|s| s.removed_at.is_none());
    if !listed {
        return Err(not_found());
    }
    let body: SignatureRequest = match body_of(req, MAX_SIGNATURE_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let input = signature_input(body)?;
    let saved = mail
        .mail()
        .save_signature(id, input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS))?;
    Ok(Json(SignatureSavedView {
        signature: full_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
    .into_response())
}

fn change_view(s: &Signature) -> SignatureChangeView {
    SignatureChangeView {
        signature: full_view(s).summary,
    }
}

/// Moves a signature to Recently Removed (kept 30 days, then forgotten). A
/// default that names it reads as No Signature until it is restored.
#[utoipa::path(
    post,
    path = "/mail/signatures/{signatureId}/remove",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("signatureId" = String, Path, description = "Signature id")),
    responses(
        (status = 200, description = "Removed", body = SignatureChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such signature of yours", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove_signature(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<SignatureChangeView>> {
    mail.count_action()?;
    let id = signature_id(&id)?;
    let s = mail
        .mail()
        .remove_signature(id)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(signature_refusal)?;
    Ok(Json(change_view(&s)))
}

/// Puts a signature removed in the last 30 days back.
#[utoipa::path(
    post,
    path = "/mail/signatures/{signatureId}/restore",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("signatureId" = String, Path, description = "Signature id")),
    responses(
        (status = 200, description = "Restored", body = SignatureChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such signature of yours, or removed over 30 days ago", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `taken` or `too_many`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn restore_signature(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<SignatureChangeView>> {
    mail.count_action()?;
    let id = signature_id(&id)?;
    let s = mail
        .mail()
        .restore_signature(id)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(signature_refusal)?;
    Ok(Json(change_view(&s)))
}

/// Sets which signature an account uses for new messages and for replies
/// and forwards (D2). Answers the whole list.
#[utoipa::path(
    put,
    path = "/mail/signature-defaults",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SignatureDefaultsRequest,
    responses(
        (status = 200, description = "Saved", body = SignatureListView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `accountId` `not_found`, or `newMessages` / `replies` `not_found` (not a listed signature of yours)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn set_signature_defaults(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_action()?;
    let body: SignatureDefaultsRequest = match body_of(req, super::extract::MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let account = account_id(&body.account_id)?;
    let new_messages = default_id(body.new_messages.as_deref(), "newMessages")?;
    let replies = default_id(body.replies.as_deref(), "replies")?;
    mail.mail()
        .set_signature_defaults(account, new_messages, replies)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|r| match r {
            ItemRefusal::NotFound => {
                problem("newMessages", "not_found", "That signature was not found.")
            }
            r => signature_refusal(r),
        })?;
    Ok(Json(list_view(&mail).await?).into_response())
}

/// Turns the "-- " line above the plain text signature on or off (D7).
#[utoipa::path(
    put,
    path = "/mail/signature-settings",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SignatureSettingsRequest,
    responses(
        (status = 200, description = "Saved", body = SignatureSettingsView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn set_signature_settings(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_action()?;
    let body: SignatureSettingsRequest = match body_of(req, super::extract::MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    mail.mail()
        .set_signature_dash_line(body.dash_line)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(SignatureSettingsView {
        dash_line: body.dash_line,
    })
    .into_response())
}

/// The person's templates (D19: for all their accounts) and how much their
/// files take.
#[utoipa::path(
    get,
    path = "/mail/templates",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The templates", body = TemplateListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn list_templates(mail: MailAccess) -> ApiResult<Json<TemplateListView>> {
    let list = mail
        .mail()
        .template_list()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(TemplateListView {
        templates: list.templates.iter().map(template_view).collect(),
        file_bytes: list.file_bytes,
        max_templates: MAX_TEMPLATES,
        max_name_length: MAX_TEMPLATE_NAME_CHARS,
        max_characters: MAX_TEMPLATE_CHARS,
        max_files: MAX_TEMPLATE_FILES,
        max_bytes: MAX_TEMPLATE_BYTES,
        max_storage_bytes: MAX_TEMPLATE_STORAGE_BYTES,
    }))
}

/// One template (listed, or removed in the last 30 days).
#[utoipa::path(
    get,
    path = "/mail/templates/{templateId}",
    tag = "mail",
    security(("session" = [])),
    params(("templateId" = String, Path, description = "Template id")),
    responses(
        (status = 200, description = "The template", body = TemplateView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such template of yours", body = ApiError),
    )
)]
pub async fn get_template(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TemplateView>> {
    let id = parse_id(&id)?;
    let t = mail
        .mail()
        .template(id)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(not_found)?;
    Ok(Json(template_view(&t)))
}

/// One file or picture of a template, with its bytes as base64 in JSON:
/// never served with its own type, so nothing in it is ever run.
#[utoipa::path(
    get,
    path = "/mail/templates/{templateId}/files/{fileId}",
    tag = "mail",
    security(("session" = [])),
    params(
        ("templateId" = String, Path, description = "Template id"),
        ("fileId" = String, Path, description = "File id"),
    ),
    responses(
        (status = 200, description = "The file", body = TemplateFileContentView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such template or file of yours", body = ApiError),
    )
)]
pub async fn template_file(
    mail: MailAccess,
    Path((id, file)): Path<(String, String)>,
) -> ApiResult<Json<TemplateFileContentView>> {
    let id = parse_id(&id)?;
    let file = parse_id(&file)?;
    let f = mail
        .mail()
        .template_file(id, file)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(not_found)?;
    Ok(Json(TemplateFileContentView {
        filename: f.filename,
        content_type: f.content_type,
        content_id: f.content_id,
        content_base64: base64::engine::general_purpose::STANDARD.encode(&f.data),
    }))
}

/// Creates a template: its HTML cleaned with the composer's allow-list, its
/// pictures checked by their bytes, its files within 5 files and 10 MB, and
/// the person's within 100 MB (D23).
#[utoipa::path(
    post,
    path = "/mail/templates",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = TemplateRequest,
    responses(
        (status = 200, description = "Created", body = TemplateSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` (`required`, `too_long`, `invalid`, `taken`, `too_many`, `too_many_kept`), `subject` `too_long`, `html` `too_long`, `accountId` `not_found`, `files` (`too_many`, `too_large`, `storage_full`), `files[i]` (`invalid`, `too_large`, `not_allowed`, `not_in_text`, `duplicate`), `keptFiles[i]` `not_found`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn create_template(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_action()?;
    let body: TemplateRequest = match body_of(req, MAX_TEMPLATE_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let input = template_input(body)?;
    let saved = mail
        .mail()
        .create_template(input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS))?;
    Ok(Json(TemplateSavedView {
        template: template_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
    .into_response())
}

/// Saves a template: its files become the kept ones, then the new ones.
#[utoipa::path(
    put,
    path = "/mail/templates/{templateId}",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("templateId" = String, Path, description = "Template id")),
    request_body = TemplateRequest,
    responses(
        (status = 200, description = "Saved", body = TemplateSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such template of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: as for `POST /mail/templates`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn save_template(
    mail: MailAccess,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_action()?;
    let id = parse_id(&id)?;
    // The template first, so every caller without it gets the same answer.
    let listed = mail
        .mail()
        .template(id)
        .await
        .map_err(|e| mail_error(&e))?
        .is_some_and(|t| t.removed_at.is_none());
    if !listed {
        return Err(not_found());
    }
    let body: TemplateRequest = match body_of(req, MAX_TEMPLATE_BODY_BYTES).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let input = template_input(body)?;
    let saved = mail
        .mail()
        .save_template(id, input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS))?;
    Ok(Json(TemplateSavedView {
        template: template_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
    .into_response())
}

/// Moves a template to Recently Removed with its files (30 days).
#[utoipa::path(
    post,
    path = "/mail/templates/{templateId}/remove",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("templateId" = String, Path, description = "Template id")),
    responses(
        (status = 200, description = "Removed", body = TemplateChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such template of yours", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove_template(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TemplateChangeView>> {
    mail.count_action()?;
    let id = parse_id(&id)?;
    let t = mail
        .mail()
        .remove_template(id)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(template_refusal)?;
    Ok(Json(TemplateChangeView {
        template: template_view(&t),
    }))
}

/// Puts a template removed in the last 30 days back, with its files.
#[utoipa::path(
    post,
    path = "/mail/templates/{templateId}/restore",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("templateId" = String, Path, description = "Template id")),
    responses(
        (status = 200, description = "Restored", body = TemplateChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such template of yours, or removed over 30 days ago", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `taken` or `too_many`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn restore_template(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TemplateChangeView>> {
    mail.count_action()?;
    let id = parse_id(&id)?;
    let t = mail
        .mail()
        .restore_template(id)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(template_refusal)?;
    Ok(Json(TemplateChangeView {
        template: template_view(&t),
    }))
}
