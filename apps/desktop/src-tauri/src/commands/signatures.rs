//! Signatures and templates in the desktop app
//! (design/mockups/signatures-templates.html, D1 to D29): the desktop's
//! counterparts of the server's routes
//! (`crates/wemailit-server/src/api/signatures.rs`), with the same wire
//! shapes, limits, codes and texts:
//!
//! - `mail_signatures` `{}`: the list, each account's two defaults and the
//!   "-- " setting (`SignatureListView`);
//! - `mail_signature` `{ signatureId }`: one with its pictures;
//! - `mail_signature_create` `{ request }`, `mail_signature_save`
//!   `{ signatureId, request }` (`SignatureSavedView`);
//! - `mail_signature_remove` / `mail_signature_restore` `{ signatureId }`;
//! - `mail_signature_defaults` `{ request: { accountId, newMessages?,
//!   replies? } }` (the list), `mail_signature_settings`
//!   `{ request: { dashLine } }`;
//! - `mail_templates` `{}`, `mail_template` `{ templateId }`,
//!   `mail_template_file` `{ templateId, fileId }` (base64 in JSON, never a
//!   file with its own type), `mail_template_create` `{ request }`,
//!   `mail_template_save` `{ templateId, request }`, `mail_template_remove`
//!   and `mail_template_restore` `{ templateId }`.
//!
//! **Where they live (D24, D25).** In this computer's mail store (SQLite),
//! for the local owner; never synced with a WeMailIt server, also when the
//! app is linked to one: these commands never call the server.
//!
//! **Security.** Every text is cleaned by the engine with the composer's
//! allow-list (D12) whatever the window sent; pictures are checked by their
//! bytes (never SVG), their details removed, never fetched from the
//! internet (D5); files are kept within the limits of D23. An id that is not
//! the owner's is `404`. Every change counts towards the mail action window.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::signatures::{
    Cleaned, FileUpload, ItemRefusal, PictureUpload, SaveProblem, Signature, SignatureFormat,
    SignatureInput, SignatureSummary, Template, TemplateInput, MAX_SIGNATURES, MAX_SIGNATURE_CHARS,
    MAX_SIGNATURE_NAME_CHARS, MAX_SIGNATURE_PICTURES, MAX_SIGNATURE_PICTURE_BYTES,
    MAX_SIGNATURE_ROWS, MAX_TEMPLATES, MAX_TEMPLATE_BYTES, MAX_TEMPLATE_CHARS, MAX_TEMPLATE_FILES,
    MAX_TEMPLATE_NAME_CHARS, MAX_TEMPLATE_ROWS, MAX_TEMPLATE_STORAGE_BYTES,
    RECENTLY_REMOVED_SECONDS,
};
use wemailit_core::AccountId;

use super::error::{mail_error, CommandError, FieldError};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::NoArgs;

/// The signature and template commands, each one server operation.
pub const SIGNATURE_COMMANDS: &[&str] = &[
    "mail_signatures",
    "mail_signature",
    "mail_signature_create",
    "mail_signature_save",
    "mail_signature_remove",
    "mail_signature_restore",
    "mail_signature_defaults",
    "mail_signature_settings",
    "mail_templates",
    "mail_template",
    "mail_template_file",
    "mail_template_create",
    "mail_template_save",
    "mail_template_remove",
    "mail_template_restore",
];

/// Largest arguments of `mail_signature_create` and `mail_signature_save`
/// (the server's `MAX_SIGNATURE_BODY_BYTES`).
pub const MAX_SIGNATURE_ARGS_BYTES: usize = 1024 * 1024 + 256 * 1024;

/// Largest arguments of `mail_template_create` and `mail_template_save`
/// (the server's `MAX_TEMPLATE_BODY_BYTES`).
pub const MAX_TEMPLATE_ARGS_BYTES: usize = 15 * 1024 * 1024;

/// Formatted or Plain Text Only (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureFormatView {
    /// HTML.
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

/// The server's `SignatureView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureView {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormatView,
    /// The cleaned HTML or the text.
    pub body: String,
    /// How many pictures.
    pub picture_count: usize,
    /// Their bytes together.
    pub picture_bytes: usize,
    /// When it last changed.
    pub updated_at: i64,
    /// When it was removed, or null.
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

/// The server's `SignaturePictureView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignaturePictureView {
    /// Its Content-ID.
    pub content_id: String,
    /// Its type, by its bytes.
    pub content_type: String,
    /// Its file name.
    pub filename: String,
    /// Its size.
    pub size: usize,
    /// Its bytes, base64.
    pub content_base64: String,
}

/// The server's `SignatureFullView`.
#[derive(Debug, Clone, Serialize)]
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

/// The server's `SignatureDefaultsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureDefaultsView {
    /// The account.
    pub account_id: String,
    /// New messages, or null.
    pub new_messages: Option<String>,
    /// Replies and forwards, or null.
    pub replies: Option<String>,
}

/// The server's `SignatureListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureListView {
    /// The signatures, then Recently Removed.
    pub signatures: Vec<SignatureView>,
    /// Each account's defaults.
    pub defaults: Vec<SignatureDefaultsView>,
    /// The "-- " line.
    pub dash_line: bool,
    /// 50.
    pub max_signatures: usize,
    /// 60.
    pub max_name_length: usize,
    /// 10,000.
    pub max_characters: usize,
    /// 3.
    pub max_pictures: usize,
    /// 512 KB.
    pub max_picture_bytes: usize,
}

/// The server's `CleanedView`.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanedView {
    /// Pictures by web address left out.
    pub remote_pictures: usize,
    /// Other parts removed.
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

/// The server's `SignatureSavedView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureSavedView {
    /// The signature now.
    pub signature: SignatureFullView,
    /// What the cleaning removed.
    pub cleaned: CleanedView,
}

/// The server's `SignatureChangeView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureChangeView {
    /// The signature now.
    pub signature: SignatureView,
}

/// The server's `SignatureSettingsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureSettingsView {
    /// The "-- " line.
    pub dash_line: bool,
}

/// The server's `TemplateFileView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateFileView {
    /// Its id.
    pub id: String,
    /// Its file name.
    pub filename: String,
    /// Its type.
    pub content_type: String,
    /// Its size.
    pub size: usize,
    /// A picture of the text: its Content-ID.
    pub content_id: Option<String>,
}

/// The server's `TemplateView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateView {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// For one account, or null.
    pub account_id: Option<String>,
    /// Its subject.
    pub subject: String,
    /// The cleaned HTML.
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

/// The server's `TemplateListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateListView {
    /// The templates, then Recently Removed.
    pub templates: Vec<TemplateView>,
    /// Bytes of all files.
    pub file_bytes: u64,
    /// 200.
    pub max_templates: usize,
    /// 80.
    pub max_name_length: usize,
    /// 50,000.
    pub max_characters: usize,
    /// 5.
    pub max_files: usize,
    /// 10 MB.
    pub max_bytes: usize,
    /// 100 MB.
    pub max_storage_bytes: u64,
}

/// The server's `TemplateSavedView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSavedView {
    /// The template now.
    pub template: TemplateView,
    /// What the cleaning removed.
    pub cleaned: CleanedView,
}

/// The server's `TemplateChangeView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateChangeView {
    /// The template now.
    pub template: TemplateView,
}

/// The server's `TemplateFileContentView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateFileContentView {
    /// Its file name.
    pub filename: String,
    /// Its type.
    pub content_type: String,
    /// A picture of the text: its Content-ID.
    pub content_id: Option<String>,
    /// Its bytes, base64.
    pub content_base64: String,
}

/// The server's `PictureInputView`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PictureInputView {
    /// Its Content-ID.
    pub content_id: String,
    /// Its file name.
    pub filename: String,
    /// Its bytes, base64.
    pub content_base64: String,
}

/// The server's `SignatureRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureRequest {
    /// Its name.
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormatView,
    /// HTML or text.
    pub body: String,
    /// Its pictures.
    #[serde(default)]
    pub pictures: Vec<PictureInputView>,
}

/// `{ request }`: `mail_signature_create`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureCreateArgs {
    /// The server's `SignatureRequest`.
    pub request: SignatureRequest,
}

/// `{ signatureId, request }`: `mail_signature_save`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureSaveArgs {
    /// The signature.
    pub signature_id: i64,
    /// The server's `SignatureRequest`.
    pub request: SignatureRequest,
}

/// `{ signatureId }`: `mail_signature`, `mail_signature_remove`,
/// `mail_signature_restore`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureArgs {
    /// The signature.
    pub signature_id: i64,
}

/// The server's `SignatureDefaultsRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureDefaultsRequest {
    /// The account.
    pub account_id: String,
    /// New messages, or null.
    #[serde(default)]
    pub new_messages: Option<String>,
    /// Replies and forwards, or null.
    #[serde(default)]
    pub replies: Option<String>,
}

/// `{ request }`: `mail_signature_defaults`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureDefaultsArgs {
    /// The server's `SignatureDefaultsRequest`.
    pub request: SignatureDefaultsRequest,
}

/// The server's `SignatureSettingsRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureSettingsRequest {
    /// The "-- " line.
    pub dash_line: bool,
}

/// `{ request }`: `mail_signature_settings`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignatureSettingsArgs {
    /// The server's `SignatureSettingsRequest`.
    pub request: SignatureSettingsRequest,
}

/// The server's `TemplateFileInputView`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateFileInputView {
    /// Its file name.
    pub filename: String,
    /// Its type as the computer gave it.
    #[serde(default)]
    pub content_type: String,
    /// A picture of the text: its Content-ID.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub content_id: Option<String>,
    /// Its bytes, base64.
    pub content_base64: String,
}

/// The server's `TemplateRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateRequest {
    /// Its name.
    pub name: String,
    /// For one account, or null.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub account_id: Option<String>,
    /// Its subject.
    #[serde(default)]
    pub subject: String,
    /// Its HTML.
    pub html: String,
    /// Files to keep, by id.
    #[serde(default)]
    pub kept_files: Vec<String>,
    /// New files.
    #[serde(default)]
    pub files: Vec<TemplateFileInputView>,
}

/// `{ request }`: `mail_template_create`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateCreateArgs {
    /// The server's `TemplateRequest`.
    pub request: TemplateRequest,
}

/// `{ templateId, request }`: `mail_template_save`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateSaveArgs {
    /// The template.
    pub template_id: i64,
    /// The server's `TemplateRequest`.
    pub request: TemplateRequest,
}

/// `{ templateId }`: `mail_template`, `mail_template_remove`,
/// `mail_template_restore`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateArgs {
    /// The template.
    pub template_id: i64,
}

/// `{ templateId, fileId }`: `mail_template_file`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateFileArgs {
    /// The template.
    pub template_id: i64,
    /// The file.
    pub file_id: i64,
}

/// Runs command `name` (one of [`SIGNATURE_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_signatures" => {
            let _: NoArgs = parse(args)?;
            to_json(list_view(host).await)
        }
        "mail_signature" => to_json(get_signature(host, parse(args)?).await),
        "mail_signature_create" => to_json(create_signature(host, parse(args)?).await),
        "mail_signature_save" => to_json(save_signature(host, parse(args)?).await),
        "mail_signature_remove" => to_json(remove_signature(host, parse(args)?).await),
        "mail_signature_restore" => to_json(restore_signature(host, parse(args)?).await),
        "mail_signature_defaults" => to_json(set_defaults(host, parse(args)?).await),
        "mail_signature_settings" => to_json(set_settings(host, parse(args)?).await),
        "mail_templates" => {
            let _: NoArgs = parse(args)?;
            to_json(list_templates(host).await)
        }
        "mail_template" => to_json(get_template(host, parse(args)?).await),
        "mail_template_file" => to_json(template_file(host, parse(args)?).await),
        "mail_template_create" => to_json(create_template(host, parse(args)?).await),
        "mail_template_save" => to_json(save_template(host, parse(args)?).await),
        "mail_template_remove" => to_json(remove_template(host, parse(args)?).await),
        "mail_template_restore" => to_json(restore_template(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

fn refusal(r: ItemRefusal, what: &str, max: usize, rows: usize) -> CommandError {
    match r {
        ItemRefusal::Full => CommandError::problem(
            "name",
            "too_many",
            &format!("You have {max} {what}s, the most there can be. Remove one first."),
        ),
        ItemRefusal::TooManyRows => CommandError::problem(
            "name",
            "too_many_kept",
            &format!(
                "You have made {rows} {what}s in the last 30 days, counting the ones you removed. Restore one under Recently Removed, or wait until removed ones are forgotten."
            ),
        ),
        ItemRefusal::NameTaken(existing) => CommandError::problem(
            "name",
            "taken",
            &format!(
                "You already have a {what} called {existing} (upper and lower case do not count)."
            ),
        ),
        ItemRefusal::NotFound => CommandError::not_found(),
        ItemRefusal::StorageFull(used) => CommandError::problem(
            "files",
            "storage_full",
            &format!(
                "Your templates' files can take {} MB together; {} KB are used. Remove a file or a template first.",
                MAX_TEMPLATE_STORAGE_BYTES / (1024 * 1024),
                used.div_ceil(1024)
            ),
        ),
        ItemRefusal::FileNotFound(i) => CommandError::problem(
            &format!("keptFiles[{i}]"),
            "not_found",
            "This file is no longer part of the template.",
        ),
        ItemRefusal::AccountNotFound => {
            CommandError::problem("accountId", "not_found", "That account was not found.")
        }
    }
}

fn save_problem(p: SaveProblem, what: &str, max: usize, rows: usize) -> CommandError {
    match p {
        SaveProblem::Invalid(fields) => CommandError::validation(
            fields
                .into_iter()
                .map(|f| FieldError {
                    field: f.field,
                    code: f.code.to_owned(),
                    message: f.message,
                })
                .collect(),
        ),
        SaveProblem::Refused(r) => refusal(r, what, max, rows),
    }
}

fn signature_refusal(r: ItemRefusal) -> CommandError {
    refusal(r, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS)
}

fn template_refusal(r: ItemRefusal) -> CommandError {
    refusal(r, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS)
}

fn decode(field: &str, text: &str, limit: usize) -> Result<Vec<u8>, CommandError> {
    if text.len() / 4 * 3 > limit.saturating_add(3) {
        return Err(CommandError::problem(
            field,
            "too_large",
            "This file is too large.",
        ));
    }
    base64::engine::general_purpose::STANDARD
        .decode(text.as_bytes())
        .map_err(|_| CommandError::problem(field, "invalid", "The file is not valid base64."))
}

/// A positive whole-number id in text; anything else gives `err`.
fn text_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>().ok().filter(|v| *v > 0)
}

fn account_id(raw: &str) -> Result<AccountId, CommandError> {
    text_id(raw).map(AccountId).ok_or_else(|| {
        CommandError::problem("accountId", "not_found", "That account was not found.")
    })
}

fn signature_input(body: SignatureRequest) -> Result<SignatureInput, CommandError> {
    if body.pictures.len() > MAX_SIGNATURE_PICTURES {
        return Err(CommandError::problem(
            "pictures",
            "too_many",
            &format!("A signature can have at most {MAX_SIGNATURE_PICTURES} pictures."),
        ));
    }
    let mut pictures = Vec::with_capacity(body.pictures.len());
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

fn template_input(body: TemplateRequest) -> Result<TemplateInput, CommandError> {
    let account = body.account_id.as_deref().map(account_id).transpose()?;
    let mut kept = Vec::with_capacity(body.kept_files.len());
    for (i, k) in body.kept_files.iter().enumerate() {
        kept.push(text_id(k).ok_or_else(|| {
            CommandError::problem(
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
            return Err(CommandError::problem(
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

async fn list_view(host: &MailHost) -> Result<SignatureListView, CommandError> {
    let list = host
        .mail()?
        .signature_list()
        .await
        .map_err(|e| mail_error(&e))?;
    let text = |v: Option<i64>| v.map(|v| v.to_string());
    Ok(SignatureListView {
        signatures: list.signatures.iter().map(SignatureView::from).collect(),
        defaults: list
            .defaults
            .iter()
            .map(|d| SignatureDefaultsView {
                account_id: d.account.0.to_string(),
                new_messages: text(d.new_messages),
                replies: text(d.replies),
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

async fn own_signature(host: &MailHost, signature: i64) -> Result<Signature, CommandError> {
    let signature = id(signature)?;
    host.mail()?
        .signature(signature)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(CommandError::not_found)
}

async fn get_signature(
    host: &MailHost,
    args: SignatureArgs,
) -> Result<SignatureFullView, CommandError> {
    Ok(full_view(&own_signature(host, args.signature_id).await?))
}

async fn create_signature(
    host: &MailHost,
    args: SignatureCreateArgs,
) -> Result<SignatureSavedView, CommandError> {
    host.hit_action()?;
    let input = signature_input(args.request)?;
    let saved = host
        .mail()?
        .create_signature(input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS))?;
    Ok(SignatureSavedView {
        signature: full_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
}

async fn save_signature(
    host: &MailHost,
    args: SignatureSaveArgs,
) -> Result<SignatureSavedView, CommandError> {
    host.hit_action()?;
    // The signature first, so every caller without it gets the same answer.
    if own_signature(host, args.signature_id)
        .await?
        .removed_at
        .is_some()
    {
        return Err(CommandError::not_found());
    }
    let input = signature_input(args.request)?;
    let saved = host
        .mail()?
        .save_signature(args.signature_id, input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "signature", MAX_SIGNATURES, MAX_SIGNATURE_ROWS))?;
    Ok(SignatureSavedView {
        signature: full_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
}

async fn remove_signature(
    host: &MailHost,
    args: SignatureArgs,
) -> Result<SignatureChangeView, CommandError> {
    host.hit_action()?;
    let s = host
        .mail()?
        .remove_signature(id(args.signature_id)?)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(signature_refusal)?;
    Ok(SignatureChangeView {
        signature: full_view(&s).summary,
    })
}

async fn restore_signature(
    host: &MailHost,
    args: SignatureArgs,
) -> Result<SignatureChangeView, CommandError> {
    host.hit_action()?;
    let s = host
        .mail()?
        .restore_signature(id(args.signature_id)?)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(signature_refusal)?;
    Ok(SignatureChangeView {
        signature: full_view(&s).summary,
    })
}

fn default_id(raw: Option<&str>, field: &str) -> Result<Option<i64>, CommandError> {
    raw.map(|r| {
        text_id(r).ok_or_else(|| {
            CommandError::problem(field, "not_found", "That signature was not found.")
        })
    })
    .transpose()
}

async fn set_defaults(
    host: &MailHost,
    args: SignatureDefaultsArgs,
) -> Result<SignatureListView, CommandError> {
    host.hit_action()?;
    let r = args.request;
    let account = account_id(&r.account_id)?;
    let new_messages = default_id(r.new_messages.as_deref(), "newMessages")?;
    let replies = default_id(r.replies.as_deref(), "replies")?;
    host.mail()?
        .set_signature_defaults(account, new_messages, replies)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|r| match r {
            ItemRefusal::NotFound => {
                CommandError::problem("newMessages", "not_found", "That signature was not found.")
            }
            r => signature_refusal(r),
        })?;
    list_view(host).await
}

async fn set_settings(
    host: &MailHost,
    args: SignatureSettingsArgs,
) -> Result<SignatureSettingsView, CommandError> {
    host.hit_action()?;
    host.mail()?
        .set_signature_dash_line(args.request.dash_line)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(SignatureSettingsView {
        dash_line: args.request.dash_line,
    })
}

async fn list_templates(host: &MailHost) -> Result<TemplateListView, CommandError> {
    let list = host
        .mail()?
        .template_list()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(TemplateListView {
        templates: list.templates.iter().map(template_view).collect(),
        file_bytes: list.file_bytes,
        max_templates: MAX_TEMPLATES,
        max_name_length: MAX_TEMPLATE_NAME_CHARS,
        max_characters: MAX_TEMPLATE_CHARS,
        max_files: MAX_TEMPLATE_FILES,
        max_bytes: MAX_TEMPLATE_BYTES,
        max_storage_bytes: MAX_TEMPLATE_STORAGE_BYTES,
    })
}

async fn own_template(host: &MailHost, template: i64) -> Result<Template, CommandError> {
    let template = id(template)?;
    host.mail()?
        .template(template)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(CommandError::not_found)
}

async fn get_template(host: &MailHost, args: TemplateArgs) -> Result<TemplateView, CommandError> {
    Ok(template_view(&own_template(host, args.template_id).await?))
}

async fn template_file(
    host: &MailHost,
    args: TemplateFileArgs,
) -> Result<TemplateFileContentView, CommandError> {
    let f = host
        .mail()?
        .template_file(id(args.template_id)?, id(args.file_id)?)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(CommandError::not_found)?;
    Ok(TemplateFileContentView {
        filename: f.filename,
        content_type: f.content_type,
        content_id: f.content_id,
        content_base64: base64::engine::general_purpose::STANDARD.encode(&f.data),
    })
}

async fn create_template(
    host: &MailHost,
    args: TemplateCreateArgs,
) -> Result<TemplateSavedView, CommandError> {
    host.hit_action()?;
    let input = template_input(args.request)?;
    let saved = host
        .mail()?
        .create_template(input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS))?;
    Ok(TemplateSavedView {
        template: template_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
}

async fn save_template(
    host: &MailHost,
    args: TemplateSaveArgs,
) -> Result<TemplateSavedView, CommandError> {
    host.hit_action()?;
    if own_template(host, args.template_id)
        .await?
        .removed_at
        .is_some()
    {
        return Err(CommandError::not_found());
    }
    let input = template_input(args.request)?;
    let saved = host
        .mail()?
        .save_template(args.template_id, input)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(|p| save_problem(p, "template", MAX_TEMPLATES, MAX_TEMPLATE_ROWS))?;
    Ok(TemplateSavedView {
        template: template_view(&saved.item),
        cleaned: saved.cleaned.into(),
    })
}

async fn remove_template(
    host: &MailHost,
    args: TemplateArgs,
) -> Result<TemplateChangeView, CommandError> {
    host.hit_action()?;
    let t = host
        .mail()?
        .remove_template(id(args.template_id)?)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(template_refusal)?;
    Ok(TemplateChangeView {
        template: template_view(&t),
    })
}

async fn restore_template(
    host: &MailHost,
    args: TemplateArgs,
) -> Result<TemplateChangeView, CommandError> {
    host.hit_action()?;
    let t = host
        .mail()?
        .restore_template(id(args.template_id)?)
        .await
        .map_err(|e| mail_error(&e))?
        .map_err(template_refusal)?;
    Ok(TemplateChangeView {
        template: template_view(&t),
    })
}

#[cfg(test)]
#[path = "signatures_tests.rs"]
mod tests;
