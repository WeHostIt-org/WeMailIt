//! Signatures and templates (design/mockups/signatures-templates.html,
//! decisions D1 to D29): the limits, the checks and the cleaning that the
//! server and the desktop app share. The store keeps them per owner
//! (`store/signatures.rs`); the engine runs the checks below before anything
//! is written (`engine/signatures.rs`).
//!
//! - **Cleaning** ([`clean_html`], D12): the HTML of a signature or a
//!   template keeps only what the composer itself writes: paragraphs and
//!   line breaks, bold, italic and underline, lists, quotes, `http`,
//!   `https` and `mailto` links, and pictures kept inside (`cid:`) with their
//!   description and size. Colours, fonts, styles, classes, tables, scripts,
//!   forms and every other address are removed; pictures by web address are
//!   left out and counted, never fetched. The browser cleans with the same
//!   list when something is pasted and when it is inserted; this is the
//!   server-side copy, so a request that skips the browser gets no further.
//! - **Pictures** ([`check_picture`], D5): PNG, JPEG, GIF or WebP by their
//!   bytes (never SVG, never by the name or the declared type), a readable
//!   size within the composer's limits, not moving, and their location and
//!   camera details removed.
//! - **Limits** (D13, D23): see the constants.
//!
//! Placeholders (D18) are the four words in square brackets
//! ([`PLACEHOLDERS`], "[First Name]"): plain text, so they survive every
//! editor, both formats and the cleaning above, and a placeholder that is not
//! filled is sent as it reads.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::compose::SendFieldError;
use crate::model::AccountId;

pub use crate::tags::RECENTLY_REMOVED_SECONDS;

/// Most signatures a person has (D13), not counting Recently Removed.
pub const MAX_SIGNATURES: usize = 50;
/// Most signature rows kept, the removed ones of the last 30 days included:
/// creating and removing cannot grow the store without end.
pub const MAX_SIGNATURE_ROWS: usize = 200;
/// Longest signature name, in characters (D13).
pub const MAX_SIGNATURE_NAME_CHARS: usize = 60;
/// Longest signature text, in characters of its text (D13).
pub const MAX_SIGNATURE_CHARS: usize = 10_000;
/// Most pictures in one signature (D13).
pub const MAX_SIGNATURE_PICTURES: usize = 3;
/// Most bytes of a signature's pictures together, after their details are
/// removed (D13).
pub const MAX_SIGNATURE_PICTURE_BYTES: usize = 512 * 1024;
/// Most bytes of a signature's HTML as sent, before cleaning.
pub const MAX_SIGNATURE_HTML_BYTES: usize = 256 * 1024;

/// Most templates a person has (D23), not counting Recently Removed.
pub const MAX_TEMPLATES: usize = 200;
/// Most template rows kept, the removed ones of the last 30 days included.
pub const MAX_TEMPLATE_ROWS: usize = 600;
/// Longest template name, in characters (D23).
pub const MAX_TEMPLATE_NAME_CHARS: usize = 80;
/// Longest template text, in characters of its text (D23).
pub const MAX_TEMPLATE_CHARS: usize = 50_000;
/// Longest template subject, in characters.
pub const MAX_TEMPLATE_SUBJECT_CHARS: usize = 255;
/// Most bytes of a template's HTML as sent, before cleaning.
pub const MAX_TEMPLATE_HTML_BYTES: usize = 1024 * 1024;
/// Most files (attachments) of one template (D23).
pub const MAX_TEMPLATE_FILES: usize = 5;
/// Most pictures in one template's text (the composer's picture rules, D23).
pub const MAX_TEMPLATE_PICTURES: usize = 20;
/// Most bytes of a template's files and pictures together (D23).
pub const MAX_TEMPLATE_BYTES: usize = 10 * 1024 * 1024;
/// Most bytes of all of a person's template files and pictures, the removed
/// templates of the last 30 days included (D23).
pub const MAX_TEMPLATE_STORAGE_BYTES: u64 = 100 * 1024 * 1024;

/// The four placeholders (D18): what is typed into a template, and its key.
pub const PLACEHOLDERS: [(&str, &str); 4] = [
    ("[First Name]", "first_name"),
    ("[Full Name]", "full_name"),
    ("[My Name]", "my_name"),
    ("[Today]", "today"),
];

/// How a signature is written (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureFormat {
    /// Formatted: HTML, the plain text version made from it.
    Rich,
    /// Plain Text Only: the text as typed.
    Plain,
}

impl SignatureFormat {
    /// The stored word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rich => "rich",
            Self::Plain => "plain",
        }
    }

    /// The stored word read back.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "rich" => Some(Self::Rich),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }
}

/// A picture kept inside a signature or a template's text.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredPicture {
    /// Its Content-ID (32 hex digits, `@wemailit`).
    pub content_id: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`, by its bytes.
    pub content_type: String,
    /// Its file name (cleaned).
    pub filename: String,
    /// Its bytes, the details removed.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for StoredPicture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredPicture")
            .field("content_id", &self.content_id)
            .field("content_type", &self.content_type)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// A picture as a request carries it, before it is checked.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PictureUpload {
    /// Its Content-ID, as the text shows it (`cid:…`).
    pub content_id: String,
    /// Its file name.
    pub filename: String,
    /// Its bytes.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for PictureUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PictureUpload")
            .field("content_id", &self.content_id)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// One signature, with its pictures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Its id.
    pub id: i64,
    /// Its name (only the person sees it).
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormat,
    /// The cleaned HTML (formatted) or the text (plain).
    pub body: String,
    /// The pictures its HTML shows.
    pub pictures: Vec<StoredPicture>,
    /// When it last changed (Unix seconds).
    pub updated_at: i64,
    /// When it was removed (Recently Removed), or `None`.
    pub removed_at: Option<i64>,
}

/// A signature as the list shows it: everything but the pictures' bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignatureSummary {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Formatted or Plain Text Only.
    pub format: SignatureFormat,
    /// The cleaned HTML (formatted) or the text (plain).
    pub body: String,
    /// How many pictures it has.
    pub picture_count: usize,
    /// Their bytes together.
    pub picture_bytes: usize,
    /// When it last changed.
    pub updated_at: i64,
    /// When it was removed, or `None`.
    pub removed_at: Option<i64>,
}

/// Which signature an account uses (D2, D3): `None` is No Signature, as is
/// a signature under Recently Removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SignatureDefaults {
    /// The account.
    pub account: AccountId,
    /// For new messages.
    pub new_messages: Option<i64>,
    /// For replies and forwards.
    pub replies: Option<i64>,
}

/// Everything Settings → Signatures shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignatureList {
    /// The signatures by name, then those removed in the last 30 days, the
    /// latest removal first.
    pub signatures: Vec<SignatureSummary>,
    /// Each account the person sees, with its two defaults.
    pub defaults: Vec<SignatureDefaults>,
    /// Put "-- " above the signature in plain text (D7; on unless turned off).
    pub dash_line: bool,
}

/// A signature to create or save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInput {
    /// Its name.
    pub name: String,
    /// Its format.
    pub format: SignatureFormat,
    /// HTML (formatted) or text (plain).
    pub body: String,
    /// The pictures the HTML shows (all of them, every time).
    pub pictures: Vec<PictureUpload>,
}

/// A file or a picture of a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateFile {
    /// Its id.
    pub id: i64,
    /// Its file name.
    pub filename: String,
    /// Its type (stored as the person's computer gave it, checked to be a
    /// type and nothing else; pictures by their bytes).
    pub content_type: String,
    /// Its size in bytes.
    pub size: usize,
    /// A picture of the text: its Content-ID; `None` for an attachment.
    pub content_id: Option<String>,
}

/// A file's bytes, for the composer to attach.
#[derive(Clone, PartialEq, Eq)]
pub struct TemplateFileData {
    /// Its file name.
    pub filename: String,
    /// Its type.
    pub content_type: String,
    /// A picture of the text: its Content-ID.
    pub content_id: Option<String>,
    /// Its bytes.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for TemplateFileData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TemplateFileData")
            .field("filename", &self.filename)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// One template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Template {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Shown only when writing from this account (D19); `None`: every account.
    pub account: Option<AccountId>,
    /// Its subject, or empty.
    pub subject: String,
    /// The cleaned HTML.
    pub html: String,
    /// Its files and pictures.
    pub files: Vec<TemplateFile>,
    /// When it last changed.
    pub updated_at: i64,
    /// When it was removed, or `None`.
    pub removed_at: Option<i64>,
}

/// Everything Settings → Templates shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateList {
    /// The templates by name, then those removed in the last 30 days.
    pub templates: Vec<Template>,
    /// Bytes of all the person's template files, the removed ones included.
    pub file_bytes: u64,
}

/// A new file of a template, as a request carries it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FileUpload {
    /// Its file name.
    pub filename: String,
    /// Its declared type (checked to be a type).
    pub content_type: String,
    /// A picture of the text: its Content-ID (the bytes decide its type).
    pub content_id: Option<String>,
    /// Its bytes.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for FileUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileUpload")
            .field("filename", &self.filename)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// A template to create or save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateInput {
    /// Its name.
    pub name: String,
    /// For one account only, or every account.
    pub account: Option<AccountId>,
    /// Its subject (may be empty).
    pub subject: String,
    /// Its HTML.
    pub html: String,
    /// The files and pictures of the saved template to keep, by id.
    pub kept_files: Vec<i64>,
    /// New files and pictures.
    pub files: Vec<FileUpload>,
}

/// What the cleaning removed (D12), for the note.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Cleaned {
    /// Pictures by web address left out.
    pub remote_pictures: usize,
    /// Other formatting or parts removed.
    pub other: bool,
}

/// Why a signature or template change was refused, besides a field problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemRefusal {
    /// The person has the most there can be.
    Full,
    /// Too many rows with the removed ones of the last 30 days.
    TooManyRows,
    /// Another listed one has this name (ignoring case): its name.
    NameTaken(String),
    /// No such signature or template of the person (or removed too long ago).
    NotFound,
    /// The person's template files would pass
    /// [`MAX_TEMPLATE_STORAGE_BYTES`]: the bytes used now.
    StorageFull(u64),
    /// A kept file is not one of the template's (its place in the list).
    FileNotFound(usize),
    /// The account named is not one of the person's.
    AccountNotFound,
}

/// The answer of a change: the item, or why not.
pub type ItemChange<T> = std::result::Result<T, ItemRefusal>;

/// A signature or template as saved, with what the cleaning removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved<T> {
    /// The item now.
    pub item: T,
    /// What the cleaning removed.
    pub cleaned: Cleaned,
}

/// Why a create or save did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveProblem {
    /// Field problems: nothing was written.
    Invalid(Vec<SendFieldError>),
    /// Refused by the list's rules.
    Refused(ItemRefusal),
}

/// The answer of a create or save.
pub type ItemSave<T> = std::result::Result<Saved<T>, SaveProblem>;

/// Two names are the same name: equal ignoring case.
pub fn same_name(a: &str, b: &str) -> bool {
    crate::tags::same_tag_name(a, b)
}

fn problem(
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
) -> SendFieldError {
    SendFieldError {
        field: field.into(),
        code,
        message: message.into(),
    }
}

/// A name checked: trimmed, 1 to `max` characters, no line breaks or
/// control characters.
fn check_name(name: &str, max: usize, what: &str, errors: &mut Vec<SendFieldError>) -> String {
    let name = name.trim();
    if name.is_empty() {
        errors.push(problem(
            "name",
            "required",
            format!("Type a name for the {what}."),
        ));
    } else if name.chars().any(crate::tags::not_in_a_name) {
        errors.push(problem(
            "name",
            "invalid",
            "A name cannot have line breaks or control characters.",
        ));
    } else {
        let n = name.chars().count();
        if n > max {
            errors.push(problem(
                "name",
                "too_long",
                format!("Use at most {max} characters. This name has {n}."),
            ));
        }
    }
    name.to_owned()
}

/// A plain text checked: no control characters but line breaks and tabs;
/// `\r\n` becomes `\n`.
fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

/// The tags the cleaning keeps (the composer's own, `editorModel.ts`).
const TAGS: &[&str] = &[
    "p",
    "div",
    "br",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "ul",
    "ol",
    "li",
    "blockquote",
    "a",
    "img",
];

/// Removed with everything inside them.
const REMOVED_WITH_CONTENT: &[&str] = &[
    "script", "style", "svg", "math", "template", "noscript", "iframe", "object", "embed", "title",
    "head", "textarea", "select", "button", "video", "audio", "canvas",
];

/// The style the composer writes on its pictures, the only style kept.
const PICTURE_STYLE: &str = "max-width:100%;height:auto";

/// Longest picture description kept (as `editorModel.ts`).
const MAX_DESCRIPTION_CHARS: usize = 500;

/// Cleans the HTML of a signature or a template (D12): see the module docs.
/// `pictures` are the Content-IDs the item carries; a `cid:` picture not
/// among them is removed (and counted with `other`).
pub fn clean_html<S: std::hash::BuildHasher>(
    html: &str,
    pictures: &HashSet<String, S>,
) -> (String, Cleaned) {
    let remote = Arc::new(AtomicUsize::new(0));
    let unknown = Arc::new(AtomicUsize::new(0));
    let allowed: Arc<HashSet<String>> = Arc::new(pictures.iter().cloned().collect());
    let filter_remote = Arc::clone(&remote);
    let filter_unknown = Arc::clone(&unknown);
    let mut attributes = std::collections::HashMap::new();
    attributes.insert("a", ["href"].into_iter().collect::<HashSet<&str>>());
    attributes.insert(
        "img",
        ["src", "alt", "width", "class", "style"]
            .into_iter()
            .collect::<HashSet<&str>>(),
    );
    let mut builder = ammonia::Builder::empty();
    builder
        .tags(TAGS.iter().copied().collect())
        .clean_content_tags(REMOVED_WITH_CONTENT.iter().copied().collect())
        .tag_attributes(attributes)
        .url_schemes(["http", "https", "mailto", "cid"].into_iter().collect())
        .url_relative(ammonia::UrlRelative::Deny)
        .link_rel(None)
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            filter(
                element,
                attribute,
                value,
                &allowed,
                &filter_remote,
                &filter_unknown,
            )
        });
    let out = builder.clean(html).to_string();
    let out = without_empty_pictures(&out);
    let remote_pictures = remote.load(Ordering::Relaxed);
    let (tags_in, attrs_in, _) = scan(html);
    let (tags_out, attrs_out, _) = scan(&out);
    let other = unknown.load(Ordering::Relaxed) > 0
        || tags_out.saturating_add(remote_pictures) < tags_in
        || attrs_out.saturating_add(remote_pictures) < attrs_in;
    (
        out,
        Cleaned {
            remote_pictures,
            other,
        },
    )
}

fn filter<'u>(
    element: &str,
    attribute: &str,
    value: &'u str,
    allowed: &HashSet<String>,
    remote: &AtomicUsize,
    unknown: &AtomicUsize,
) -> Option<Cow<'u, str>> {
    match (element, attribute) {
        ("a", "href") => crate::html::safe_link(value).map(Cow::Owned),
        ("img", "src") => {
            let v = value.trim();
            if let Some(id) = v
                .get(..4)
                .filter(|p| p.eq_ignore_ascii_case("cid:"))
                .map(|_| &v[4..])
            {
                if allowed.contains(id) {
                    return Some(Cow::Owned(format!("cid:{id}")));
                }
                unknown.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            // A picture by web address: never fetched, left out and counted.
            remote.fetch_add(1, Ordering::Relaxed);
            None
        }
        ("img", "alt") => Some(Cow::Owned(
            value
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(MAX_DESCRIPTION_CHARS)
                .collect(),
        )),
        ("img", "width") => {
            (!value.is_empty() && value.len() <= 5 && value.bytes().all(|b| b.is_ascii_digit()))
                .then_some(Cow::Borrowed(value))
        }
        ("img", "class") => matches!(
            value,
            "pic--small" | "pic--medium" | "pic--large" | "pic--original"
        )
        .then_some(Cow::Borrowed(value)),
        ("img", "style") => (value == PICTURE_STYLE).then_some(Cow::Borrowed(value)),
        _ => None,
    }
}

/// The cleaned HTML without `img` elements that lost their `src`: a picture
/// that is not kept inside is left out whole. The cleaner's output is well
/// formed (every attribute value in double quotes, `"` escaped), so a scan
/// is enough.
fn without_empty_pictures(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("<img") {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let end = tag_end(tail).unwrap_or(tail.len());
        let tag = &tail[..end];
        if tag.contains(" src=\"") {
            out.push_str(tag);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Where the tag starting `s` ends (after its `>`), minding quoted values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// The attribute that marks the signature in a saved draft (D7), so a draft
/// opened again knows its signature. It is never in a message that is sent.
pub const SIGNATURE_MARKER: &str = "data-wemailit-signature";

/// `html` without any [`SIGNATURE_MARKER`] attribute (and its value), for a
/// message that is sent: the marker, and whatever an older draft or another
/// client put in it (such as the signature's private name), never leave.
pub fn without_signature_marker(html: &str) -> std::borrow::Cow<'_, str> {
    if !html.to_ascii_lowercase().contains(SIGNATURE_MARKER) {
        return std::borrow::Cow::Borrowed(html);
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let tail = &rest[lt..];
        let Some(end) = tag_end(tail) else {
            // An unclosed tag: what is left goes through as one tag.
            out.push_str(&without_marker_in_tag(tail));
            return std::borrow::Cow::Owned(out);
        };
        out.push_str(&without_marker_in_tag(&tail[..end]));
        rest = &tail[end..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// One tag (`<…>`) without the marker attribute, wherever it is among the
/// others and however its value is quoted.
fn without_marker_in_tag(tag: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    let bytes = tag.as_bytes();
    let len = bytes.len();
    let skip_space = |mut k: usize| {
        while k < len && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        k
    };
    let mut out = String::with_capacity(tag.len());
    let (mut i, mut copied) = (0, 0);
    let mut quote: Option<u8> = None;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let name = skip_space(i);
        let named = (b.is_ascii_whitespace() || b == b'/')
            && lower[name..].starts_with(SIGNATURE_MARKER)
            && !bytes
                .get(name + SIGNATURE_MARKER.len())
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':'));
        if !named {
            i += 1;
            continue;
        }
        let mut end = name + SIGNATURE_MARKER.len();
        let eq = skip_space(end);
        if bytes.get(eq) == Some(&b'=') {
            let value = skip_space(eq + 1);
            end = match bytes.get(value) {
                Some(&q @ (b'"' | b'\'')) => tag[value + 1..]
                    .find(char::from(q))
                    .map_or(len, |close| value + 1 + close + 1),
                Some(_) => tag[value..]
                    .find(|c: char| c.is_ascii_whitespace() || c == '>')
                    .map_or(len, |stop| value + stop),
                None => value,
            };
        }
        // Keep a "/" that came before the name; drop the space with it.
        let cut = if b == b'/' { i + 1 } else { i };
        out.push_str(&tag[copied..cut]);
        copied = end;
        i = end;
    }
    out.push_str(&tag[copied..]);
    out
}

/// Counts in `html`: start tags, attributes with a value, and characters of
/// text (a character reference counts as one).
fn scan(html: &str) -> (usize, usize, usize) {
    let (mut tags, mut attrs, mut chars) = (0usize, 0usize, 0usize);
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            let next = rest[1..].chars().next();
            if next.is_some_and(|n| n.is_ascii_alphabetic() || n == '!' || n == '/' || n == '?') {
                let end = tag_end(rest).unwrap_or(rest.len());
                let tag = &rest[..end];
                if !tag.starts_with("</") {
                    tags += 1;
                    attrs += count_attributes(tag);
                }
                rest = &rest[end..];
                continue;
            }
        }
        if c == '&' {
            if let Some(semi) = rest[..rest.len().min(12)].find(';') {
                chars += 1;
                rest = &rest[semi + 1..];
                continue;
            }
        }
        if !matches!(c, '\n' | '\r') {
            chars += 1;
        }
        rest = &rest[c.len_utf8()..];
    }
    (tags, attrs, chars)
}

fn count_attributes(tag: &str) -> usize {
    let mut quote: Option<char> = None;
    let mut n = 0;
    for c in tag.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '=') => n += 1,
            _ => {}
        }
    }
    n
}

/// Characters of text in cleaned HTML (what the limits count).
pub fn text_chars(html: &str) -> usize {
    scan(html).2
}

/// Why a picture was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureRefusal {
    /// Not a PNG, JPEG, GIF or WebP by its bytes (SVG included).
    NotPicture,
    /// A moving WebP picture.
    Moving,
    /// Its size cannot be read, or is over the composer's limits.
    TooManyPixels,
    /// Its details could not be removed.
    DetailsNotRemoved,
    /// Its Content-ID is not one the composer makes.
    ContentId,
}

/// A picture checked by its bytes (D5): its type, a readable size within the
/// composer's limits ([`crate::compose::pictures::MAX_PICTURE_SIDE`]), not
/// moving, and its location and camera details removed.
///
/// # Errors
///
/// Why it was refused.
pub fn check_picture(p: PictureUpload) -> Result<StoredPicture, PictureRefusal> {
    use crate::compose::pictures::{new_content_id_ok, MAX_PICTURE_PIXELS, MAX_PICTURE_SIDE};
    if !new_content_id_ok(&p.content_id) {
        return Err(PictureRefusal::ContentId);
    }
    let Some(kind) = crate::html::raster_type(&p.data) else {
        return Err(PictureRefusal::NotPicture);
    };
    if crate::compose::picture_details::moving_webp(&p.data) {
        return Err(PictureRefusal::Moving);
    }
    match crate::html::image::declared(&p.data) {
        Some((w, h))
            if w > 0
                && h > 0
                && w <= MAX_PICTURE_SIDE
                && h <= MAX_PICTURE_SIDE
                && u64::from(w) * u64::from(h) <= MAX_PICTURE_PIXELS => {}
        _ => return Err(PictureRefusal::TooManyPixels),
    }
    let data = crate::compose::picture_details::remove_details(&p.data)
        .ok_or(PictureRefusal::DetailsNotRemoved)?;
    let extension = match kind {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let name = crate::file_name::safe_filename(Some(&p.filename));
    let filename = if name == crate::file_name::FALLBACK_FILENAME {
        format!("picture.{extension}")
    } else {
        name
    };
    Ok(StoredPicture {
        content_id: p.content_id,
        content_type: kind.to_owned(),
        filename,
        data,
    })
}

fn picture_problem(field: String, r: PictureRefusal) -> SendFieldError {
    match r {
        PictureRefusal::NotPicture => problem(
            field,
            "not_allowed",
            "Only PNG, JPEG, GIF and WebP pictures can be kept inside.",
        ),
        PictureRefusal::Moving => problem(field, "not_allowed", "Moving WebP pictures cannot be kept inside."),
        PictureRefusal::TooManyPixels => problem(
            field,
            "too_large",
            "This picture is larger than WeMailIt keeps inside. Make it smaller.",
        ),
        PictureRefusal::DetailsNotRemoved => problem(
            field,
            "details_not_removed",
            "The location and camera details of this picture could not be removed, so it was not kept.",
        ),
        PictureRefusal::ContentId => problem(field, "invalid", "This picture's id is not one WeMailIt gives."),
    }
}

/// The Content-IDs a cleaned HTML shows (`src="cid:…"`).
pub fn pictures_shown(html: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut rest = html;
    while let Some(at) = rest.find("src=\"cid:") {
        rest = &rest[at + 9..];
        let end = rest.find('"').unwrap_or(rest.len());
        out.insert(rest[..end].to_owned());
    }
    out
}

/// A signature checked and cleaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedSignature {
    /// Its name, trimmed.
    pub name: String,
    /// Its format.
    pub format: SignatureFormat,
    /// Cleaned HTML, or the text.
    pub body: String,
    /// Its pictures, checked, in the order sent.
    pub pictures: Vec<StoredPicture>,
    /// What the cleaning removed.
    pub cleaned: Cleaned,
}

/// Checks and cleans a signature (D4, D5, D12, D13). Runs on any thread;
/// it walks every picture's bytes.
///
/// # Errors
///
/// Every field problem found.
#[allow(clippy::too_many_lines)] // One check after another, in the order of the fields.
pub fn check_signature(input: SignatureInput) -> Result<CheckedSignature, Vec<SendFieldError>> {
    let mut errors = Vec::new();
    let name = check_name(
        &input.name,
        MAX_SIGNATURE_NAME_CHARS,
        "signature",
        &mut errors,
    );
    match input.format {
        SignatureFormat::Plain => {
            if !input.pictures.is_empty() {
                errors.push(problem(
                    "pictures",
                    "not_allowed",
                    "Plain text has no pictures.",
                ));
            }
            let body = clean_text(&input.body);
            let n = body.chars().filter(|c| *c != '\n').count();
            if n > MAX_SIGNATURE_CHARS {
                errors.push(problem(
                    "body",
                    "too_long",
                    format!("A signature can have at most {MAX_SIGNATURE_CHARS} characters. This one has {n}."),
                ));
            }
            if errors.is_empty() {
                Ok(CheckedSignature {
                    name,
                    format: SignatureFormat::Plain,
                    body,
                    pictures: Vec::new(),
                    cleaned: Cleaned::default(),
                })
            } else {
                Err(errors)
            }
        }
        SignatureFormat::Rich => {
            if input.body.len() > MAX_SIGNATURE_HTML_BYTES {
                errors.push(problem(
                    "body",
                    "too_long",
                    format!("A signature can have at most {MAX_SIGNATURE_CHARS} characters."),
                ));
                return Err(errors);
            }
            if input.pictures.len() > MAX_SIGNATURE_PICTURES {
                errors.push(problem(
                    "pictures",
                    "too_many",
                    format!("A signature can have at most {MAX_SIGNATURE_PICTURES} pictures."),
                ));
                return Err(errors);
            }
            let ids: HashSet<String> = input
                .pictures
                .iter()
                .map(|p| p.content_id.clone())
                .collect();
            if ids.len() != input.pictures.len() {
                errors.push(problem(
                    "pictures",
                    "duplicate",
                    "A picture is listed twice.",
                ));
            }
            let (body, cleaned) = clean_html(&input.body, &ids);
            let n = text_chars(&body);
            if n > MAX_SIGNATURE_CHARS {
                errors.push(problem(
                    "body",
                    "too_long",
                    format!("A signature can have at most {MAX_SIGNATURE_CHARS} characters. This one has {n}."),
                ));
            }
            let shown = pictures_shown(&body);
            let mut pictures = Vec::new();
            let mut bytes = 0usize;
            for (i, p) in input.pictures.into_iter().enumerate() {
                if !shown.contains(&p.content_id) {
                    errors.push(problem(
                        format!("pictures[{i}]"),
                        "not_in_text",
                        "This picture is not in the signature's text.",
                    ));
                    continue;
                }
                match check_picture(p) {
                    Ok(p) => {
                        bytes = bytes.saturating_add(p.data.len());
                        pictures.push(p);
                    }
                    Err(r) => errors.push(picture_problem(format!("pictures[{i}]"), r)),
                }
            }
            if bytes > MAX_SIGNATURE_PICTURE_BYTES {
                errors.push(problem(
                    "pictures",
                    "too_large",
                    format!(
                        "A signature's pictures can be {} KB together; these are {} KB. Make them smaller.",
                        MAX_SIGNATURE_PICTURE_BYTES / 1024,
                        bytes.div_ceil(1024)
                    ),
                ));
            }
            if errors.is_empty() {
                Ok(CheckedSignature {
                    name,
                    format: SignatureFormat::Rich,
                    body,
                    pictures,
                    cleaned,
                })
            } else {
                Err(errors)
            }
        }
    }
}

/// A declared content type kept only when it is a plain `type/subtype` that
/// is not active content (a page, a script, SVG, XML, a message or several
/// parts); anything else is `application/octet-stream`.
pub fn safe_content_type(declared: &str) -> String {
    let t = declared
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let part_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 63
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    let active = |top: &str, sub: &str| {
        matches!(top, "multipart" | "message")
            || ["html", "xml", "svg", "script", "ecmascript", "xsl"]
                .iter()
                .any(|w| sub.contains(w))
    };
    match t.split_once('/') {
        Some((a, b)) if part_ok(a) && part_ok(b) && !active(a, b) => t,
        _ => "application/octet-stream".to_owned(),
    }
}

/// A template checked and cleaned, before the store's own checks (kept
/// files, the person's storage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedTemplate {
    /// Its name, trimmed.
    pub name: String,
    /// For one account, or all.
    pub account: Option<AccountId>,
    /// Its subject, one line.
    pub subject: String,
    /// Cleaned HTML.
    pub html: String,
    /// Kept files and pictures, by id.
    pub kept_files: Vec<i64>,
    /// New files and pictures, checked.
    pub files: Vec<TemplateFileData>,
    /// What the cleaning removed.
    pub cleaned: Cleaned,
}

/// What the saved template keeps, for [`check_template`]: its files' ids,
/// Content-IDs (pictures) and sizes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptFiles {
    /// (id, Content-ID, size) of each kept one.
    pub files: Vec<(i64, Option<String>, usize)>,
}

/// Checks and cleans a template (D18, D22, D23). `kept` are the saved
/// template's files the request keeps (the host looked them up).
///
/// # Errors
///
/// Every field problem found.
#[allow(clippy::too_many_lines)] // One check after another, in the order of the fields.
pub fn check_template(
    input: TemplateInput,
    kept: &KeptFiles,
) -> Result<CheckedTemplate, Vec<SendFieldError>> {
    let mut errors = Vec::new();
    let name = check_name(
        &input.name,
        MAX_TEMPLATE_NAME_CHARS,
        "template",
        &mut errors,
    );
    let subject: String = clean_text(&input.subject)
        .replace(['\n', '\t'], " ")
        .trim()
        .to_owned();
    let n = subject.chars().count();
    if n > MAX_TEMPLATE_SUBJECT_CHARS {
        errors.push(problem(
            "subject",
            "too_long",
            format!("Use at most {MAX_TEMPLATE_SUBJECT_CHARS} characters. This subject has {n}."),
        ));
    }
    if input.html.len() > MAX_TEMPLATE_HTML_BYTES {
        errors.push(problem(
            "html",
            "too_long",
            format!("A template can have at most {MAX_TEMPLATE_CHARS} characters."),
        ));
        return Err(errors);
    }
    let mut ids: HashSet<String> = kept
        .files
        .iter()
        .filter_map(|(_, c, _)| c.clone())
        .collect();
    let mut seen_new = HashSet::new();
    for (i, f) in input.files.iter().enumerate() {
        if let Some(c) = &f.content_id {
            if ids.contains(c) || !seen_new.insert(c.clone()) {
                errors.push(problem(
                    format!("files[{i}]"),
                    "duplicate",
                    "This picture is listed twice.",
                ));
            }
        }
    }
    ids.extend(seen_new);
    let (html, cleaned) = clean_html(&input.html, &ids);
    let n = text_chars(&html);
    if n > MAX_TEMPLATE_CHARS {
        errors.push(problem(
            "html",
            "too_long",
            format!(
                "A template can have at most {MAX_TEMPLATE_CHARS} characters. This one has {n}."
            ),
        ));
    }
    let shown = pictures_shown(&html);
    let mut files = Vec::new();
    let mut bytes = kept.files.iter().fold(0usize, |n, f| n.saturating_add(f.2));
    let mut attachments = kept.files.iter().filter(|f| f.1.is_none()).count();
    let mut pictures = kept.files.len() - attachments;
    for (i, f) in input.files.into_iter().enumerate() {
        let field = format!("files[{i}]");
        if let Some(cid) = f.content_id {
            pictures += 1;
            if !shown.contains(&cid) {
                errors.push(problem(
                    field,
                    "not_in_text",
                    "This picture is not in the template's text.",
                ));
                continue;
            }
            match check_picture(PictureUpload {
                content_id: cid,
                filename: f.filename,
                data: f.data,
            }) {
                Ok(p) => {
                    bytes = bytes.saturating_add(p.data.len());
                    files.push(TemplateFileData {
                        filename: p.filename,
                        content_type: p.content_type,
                        content_id: Some(p.content_id),
                        data: p.data,
                    });
                }
                Err(r) => errors.push(picture_problem(field, r)),
            }
        } else {
            attachments += 1;
            let raw = f.filename.trim();
            if raw.is_empty() || raw.chars().count() > 255 || raw.chars().any(char::is_control) {
                errors.push(problem(
                    field,
                    "invalid",
                    "Use a file name of 1 to 255 characters.",
                ));
                continue;
            }
            bytes = bytes.saturating_add(f.data.len());
            files.push(TemplateFileData {
                filename: crate::file_name::safe_filename(Some(raw)),
                content_type: safe_content_type(&f.content_type),
                content_id: None,
                data: f.data,
            });
        }
    }
    if attachments > MAX_TEMPLATE_FILES {
        errors.push(problem(
            "files",
            "too_many",
            format!("A template can have at most {MAX_TEMPLATE_FILES} files."),
        ));
    }
    if pictures > MAX_TEMPLATE_PICTURES {
        errors.push(problem(
            "files",
            "too_many",
            format!("A template can have at most {MAX_TEMPLATE_PICTURES} pictures in its text."),
        ));
    }
    if bytes > MAX_TEMPLATE_BYTES {
        errors.push(problem(
            "files",
            "too_large",
            format!(
                "A template's files can be {} MB together; these are {} KB.",
                MAX_TEMPLATE_BYTES / (1024 * 1024),
                bytes.div_ceil(1024)
            ),
        ));
    }
    if errors.is_empty() {
        Ok(CheckedTemplate {
            name,
            account: input.account,
            subject,
            html,
            kept_files: kept.files.iter().map(|f| f.0).collect(),
            files,
            cleaned,
        })
    } else {
        Err(errors)
    }
}

#[cfg(test)]
#[path = "signatures_tests.rs"]
mod tests;
