//! Composing outgoing messages.
//!
//! A [`Draft`] is what a front-end fills in. The engine turns it into an RFC 5322 /
//! MIME message:
//!
//! - `Date` (UTC), a random `Message-ID` on the sender's domain, `MIME-Version`.
//! - Replies get `In-Reply-To` and `References`; forwards get `References`, so both
//!   join the original conversation.
//! - Body structure: a single `text/plain` part; `multipart/alternative` when there is
//!   an HTML body; the HTML wrapped in `multipart/related` with its pictures
//!   when it shows pictures by `cid:` ([`pictures`]); wrapped in
//!   `multipart/mixed` when there are attachments.
//! - Non-ASCII subjects and display names become RFC 2047 encoded words; non-ASCII or
//!   long file names become RFC 2231 parameters. Header lines are folded at 78
//!   characters where possible.
//! - Text parts are UTF-8: `7bit` when they are short-lined ASCII, otherwise
//!   `quoted-printable`, or `base64` for mostly non-ASCII text. Attachments are
//!   `base64`. The message is therefore 7-bit clean, except addresses with non-ASCII
//!   characters, which are sent as UTF-8 and need the server's `SMTPUTF8` extension.
//! - **Bcc** recipients are only in the SMTP envelope, never in the transmitted
//!   headers. The copy stored in the Sent folder carries a `Bcc` header so the sender
//!   can see who got it.
//! - Every header value and address is checked for line breaks and other control
//!   characters, so a draft cannot inject headers.

pub(crate) mod encode;
pub(crate) mod picture_details;
pub mod pictures;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::{Attachment, EmailAddress, MessageId};
use encode::{
    base64_lines, check_address, check_text, choose_text_encoding, crlf, fold, parameter, phrase,
    quoted_printable, rfc5322_date, unstructured, with_params, TextEncoding,
};

/// Longest accepted display name, in characters.
const MAX_NAME: usize = 256;
/// Longest accepted attachment file name, in characters.
const MAX_FILENAME: usize = 255;
/// `References` entries kept: the first one plus the most recent ones.
const MAX_REFERENCES: usize = 20;

/// A message to send.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// Sender. `None` uses the account's display name and email address. Another
    /// address (an alias) must be allowed by the server for this login.
    #[serde(default)]
    pub from: Option<EmailAddress>,
    /// `To` recipients.
    #[serde(default)]
    pub to: Vec<EmailAddress>,
    /// `Cc` recipients.
    #[serde(default)]
    pub cc: Vec<EmailAddress>,
    /// Blind copies: they receive the message but appear in no transmitted header.
    #[serde(default)]
    pub bcc: Vec<EmailAddress>,
    /// `Reply-To` addresses, if replies should go elsewhere.
    #[serde(default)]
    pub reply_to: Vec<EmailAddress>,
    /// Subject (may be empty).
    #[serde(default)]
    pub subject: String,
    /// Plain-text body.
    #[serde(default)]
    pub text: String,
    /// Optional HTML body, sent as an alternative to the text. It is sent as given;
    /// the engine does not sanitise or rewrite it.
    #[serde(default)]
    pub html: Option<String>,
    /// Attachments.
    #[serde(default)]
    pub attachments: Vec<OutgoingAttachment>,
    /// The message this one replies to or forwards, for threading headers. After
    /// the message went out the engine marks it `\Answered` (a reply) or
    /// `$Forwarded` (a forward), if the mail server allows it.
    #[serde(default)]
    pub link: Option<DraftLink>,
    /// Attachments of the forwarded message to send along, by their
    /// [`Attachment::index`](crate::model::Attachment::index). Only with a
    /// [`DraftLink::Forward`]; the engine takes them from the stored (or
    /// downloaded) original when it sends, never from the caller. Inline parts
    /// referenced from the HTML (`cid:`) cannot be named. They count towards the
    /// attachment limits like [`Self::attachments`].
    #[serde(default)]
    pub forward_attachments: Vec<u32>,
    /// The saved draft this message continues, its direct predecessor: a copy
    /// in a Drafts folder of the same owner (see
    /// [`OwnerHandle::save_draft`](crate::OwnerHandle::save_draft)). Saving
    /// again replaces it (and nothing else); sending removes it once the copy
    /// in Sent is saved. Files named in [`Self::kept_attachments`] are taken
    /// from it.
    #[serde(default)]
    pub saved_copy: Option<MessageId>,
    /// For a **send** that continues [`Self::saved_copy`]: that copy's WeMailIt
    /// draft id (`None` only for a draft of another program). A copy WeMailIt
    /// wrote is used (and removed after the send) only when its recorded draft
    /// id is this one; any other answers like a missing draft and nothing is
    /// sent. Ignored by a save, which takes the draft id on its own.
    #[serde(default)]
    pub saved_draft_id: Option<String>,
    /// Attachments of [`Self::saved_copy`] to keep, by their
    /// [`Attachment::index`](crate::model::Attachment::index) in it. The engine
    /// takes them from the stored (or downloaded) copy, never from the caller;
    /// they count towards the attachment limits like [`Self::attachments`].
    #[serde(default)]
    pub kept_attachments: Vec<u32>,
    /// Pictures put in the text, new in this request (with their bytes): the
    /// HTML shows each by `cid:` and its Content-ID ([`pictures`]). They do
    /// not count as attachments, but towards the message size.
    #[serde(default)]
    pub pictures: Vec<pictures::OutgoingPicture>,
    /// Pictures in the text of [`Self::saved_copy`] to keep, by their
    /// [`Attachment::index`](crate::model::Attachment::index) in it, with
    /// their own Content-ID. The engine takes them from the stored (or
    /// downloaded) copy, never from the caller.
    #[serde(default)]
    pub kept_pictures: Vec<pictures::KeptPicture>,
}

/// A file attached to a [`Draft`].
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingAttachment {
    /// File name shown to the recipient. Path separators are replaced by `_`.
    pub filename: String,
    /// MIME type, e.g. `application/pdf` (no parameters).
    pub content_type: String,
    /// The file content.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for OutgoingAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingAttachment")
            .field("filename", &self.filename)
            .field("content_type", &self.content_type)
            .field("size", &self.data.len())
            .finish()
    }
}

/// How a draft relates to an existing (locally stored) message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message_id", rename_all = "snake_case")]
pub enum DraftLink {
    /// A reply: sets `In-Reply-To` and `References`.
    Reply(MessageId),
    /// A forward: sets `References`. The original's text is not added
    /// automatically (quote it in the body); its attachments are sent along
    /// when named in [`Draft::forward_attachments`].
    Forward(MessageId),
}

impl DraftLink {
    /// The linked message.
    pub fn message(self) -> MessageId {
        match self {
            Self::Reply(id) | Self::Forward(id) => id,
        }
    }
}

/// Whether an attachment of a message can be forwarded as a file: every part
/// can. A picture sent inside the original (an inline part with a
/// `Content-ID` its HTML shows by `cid:`) goes along as an ordinary file
/// (Pictures In Mail, decision 17: the forward quotes the original as plain
/// text, so its pictures are offered as files).
pub fn forwardable(attachment: &Attachment) -> bool {
    let _ = attachment;
    true
}

/// What is wrong with one entry of [`Draft::forward_attachments`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardProblem {
    /// The original has no forwardable attachment with this index.
    NotFound,
    /// Named twice.
    Duplicate,
    /// Larger than [`EngineLimits::max_attachment_size`](crate::EngineLimits::max_attachment_size).
    TooLarge,
}

/// The places in `requested` that repeat an earlier entry. Checked by the
/// server and the desktop app before the engine is asked, and by the engine
/// before anything is contacted.
pub fn duplicate_places(requested: &[u32]) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    requested
        .iter()
        .enumerate()
        .filter(|(_, index)| !seen.insert(**index))
        .map(|(place, _)| place)
        .collect()
}

/// One field of a refused send, worded alike by the server and the desktop app
/// (see [`forward_refusal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendFieldError {
    /// The request field, e.g. `forwardAttachments[2]`.
    pub field: String,
    /// `not_found`, `duplicate` or `too_large`.
    pub code: &'static str,
    /// English text for the person.
    pub message: String,
}

/// The top-level text of a `413 message_too_large` refusal of a draft over the
/// engine's limits, the same on the server and the desktop app.
pub const MESSAGE_TOO_LARGE: &str = "The message is larger than WeMailIt sends.";

/// How a refusal of forwarded attachments is answered: `422` (`invalid`) or
/// `413` (`too_large`), with one field per problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardRefusal {
    /// `413 message_too_large` rather than `422 validation_failed`.
    pub too_large: bool,
    /// The fields, by place in the request's `forwardAttachments`.
    pub fields: Vec<SendFieldError>,
}

/// The field for an entry of [`Draft::forward_attachments`] at `place` the
/// original has no forwardable attachment for, or for `forwardAttachments` as a
/// whole (no place) when the engine refused them late.
pub fn forward_not_found(place: Option<usize>) -> SendFieldError {
    SendFieldError {
        field: place.map_or_else(
            || "forwardAttachments".to_owned(),
            |i| format!("forwardAttachments[{i}]"),
        ),
        code: "not_found",
        message: "The original has no such attachment to forward.".to_owned(),
    }
}

/// The field for a message over [`EngineLimits::max_draft_size`](crate::EngineLimits::max_draft_size).
pub fn message_over_limit(max_draft_size: usize) -> SendFieldError {
    SendFieldError {
        field: "message".to_owned(),
        code: "too_large",
        message: format!("A message can carry at most {max_draft_size} bytes in all."),
    }
}

/// The answer to `problems` (from [`check_forward_attachments`], or an
/// engine refusal, [`crate::MailError::forward`]): entries the original does
/// not have or that are named twice give `422`; otherwise entries over
/// `max_attachment_size` give `413`. The same on the server and the desktop app.
pub fn forward_refusal(
    problems: &[(usize, ForwardProblem)],
    max_attachment_size: usize,
) -> Option<ForwardRefusal> {
    let invalid: Vec<SendFieldError> = problems
        .iter()
        .filter_map(|(place, problem)| match problem {
            ForwardProblem::NotFound => Some(forward_not_found(Some(*place))),
            ForwardProblem::Duplicate => Some(SendFieldError {
                field: format!("forwardAttachments[{place}]"),
                code: "duplicate",
                message: "This attachment is named twice.".to_owned(),
            }),
            ForwardProblem::TooLarge => None,
        })
        .collect();
    if !invalid.is_empty() {
        return Some(ForwardRefusal {
            too_large: false,
            fields: invalid,
        });
    }
    let too_large: Vec<SendFieldError> = problems
        .iter()
        .filter(|(_, p)| *p == ForwardProblem::TooLarge)
        .map(|(place, _)| SendFieldError {
            field: format!("forwardAttachments[{place}]"),
            code: "too_large",
            message: format!("Each file can be at most {max_attachment_size} bytes."),
        })
        .collect();
    (!too_large.is_empty()).then_some(ForwardRefusal {
        too_large: true,
        fields: too_large,
    })
}

/// The answer to a refusal of kept files of a saved draft
/// ([`crate::Error::KeptFilesRefused`], read from [`crate::MailError::forward`]
/// with the field [`crate::KEPT_FILES_FIELD`] or [`crate::SAVED_COPY_FIELD`]):
/// one field `{prefix}[i]` per file, `kept_file_missing` (the saved copy no
/// longer has it, or is gone) or `duplicate` give `422`; otherwise
/// `too_large` gives `413`. `prefix` is `keptAttachments` for a save and
/// `draft.keptAttachments` for a send. Nothing is removed on such a refusal.
pub fn kept_files_refusal(
    problems: &[(usize, ForwardProblem)],
    max_attachment_size: usize,
    prefix: &str,
) -> ForwardRefusal {
    let invalid: Vec<SendFieldError> = problems
        .iter()
        .filter_map(|(place, problem)| match problem {
            ForwardProblem::NotFound => Some(SendFieldError {
                field: format!("{prefix}[{place}]"),
                code: "kept_file_missing",
                message: "This file of the saved draft could not be found. Add it again, or \
                          remove it."
                    .to_owned(),
            }),
            ForwardProblem::Duplicate => Some(SendFieldError {
                field: format!("{prefix}[{place}]"),
                code: "duplicate",
                message: "This file is named twice.".to_owned(),
            }),
            ForwardProblem::TooLarge => None,
        })
        .collect();
    if !invalid.is_empty() || problems.is_empty() {
        let fields = if invalid.is_empty() {
            vec![SendFieldError {
                field: prefix.to_owned(),
                code: "kept_file_missing",
                message: "Files of the saved draft could not be found.".to_owned(),
            }]
        } else {
            invalid
        };
        return ForwardRefusal {
            too_large: false,
            fields,
        };
    }
    ForwardRefusal {
        too_large: true,
        fields: problems
            .iter()
            .map(|(place, _)| SendFieldError {
                field: format!("{prefix}[{place}]"),
                code: "too_large",
                message: format!("Each file can be at most {max_attachment_size} bytes."),
            })
            .collect(),
    }
}

/// Checks `requested` (indices into the original's attachments) against the
/// original's `available` attachments: one problem per bad entry, by its place
/// in `requested`, and the total (decoded) size of the good ones. The engine
/// runs it on its own parse of the original when it sends.
pub fn check_forward_attachments(
    available: &[Attachment],
    requested: &[u32],
    max_attachment_size: usize,
) -> (Vec<(usize, ForwardProblem)>, u64) {
    check_parts(available, requested, max_attachment_size, forwardable)
}

/// [`check_forward_attachments`] for the parts `accept` allows (a saved
/// draft's own files: every attachment).
pub(crate) fn check_parts(
    available: &[Attachment],
    requested: &[u32],
    max_attachment_size: usize,
    accept: fn(&Attachment) -> bool,
) -> (Vec<(usize, ForwardProblem)>, u64) {
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    let max = u64::try_from(max_attachment_size).unwrap_or(u64::MAX);
    for (place, index) in requested.iter().enumerate() {
        if !seen.insert(*index) {
            problems.push((place, ForwardProblem::Duplicate));
            continue;
        }
        match available.iter().find(|a| a.index == *index && accept(a)) {
            None => problems.push((place, ForwardProblem::NotFound)),
            Some(a) if a.size > max => problems.push((place, ForwardProblem::TooLarge)),
            Some(a) => total = total.saturating_add(a.size),
        }
    }
    (problems, total)
}

/// The file name a forwarded attachment of type `content_type` (the
/// original's) is sent with: the original's name cleaned like a name offered
/// for saving ([`crate::file_name::safe_filename`]: no control characters, no
/// bidirectional or other invisible formatting characters, no path
/// separators, at most 120 characters), `attachment` when nothing is left.
/// A forwarded message (`message/*`, sent as `application/octet-stream`, see
/// [`forwarded_content_type`]) ends in `.eml`, so it still opens as one.
pub(crate) fn forwarded_filename(name: Option<&str>, content_type: &str) -> String {
    let name = crate::file_name::safe_filename(name);
    if is_container_type(content_type, "message") && !name.to_ascii_lowercase().ends_with(".eml") {
        format!("{name}.eml")
    } else {
        name
    }
}

/// Whether `content_type` is of the top-level type `top` (`multipart`,
/// `message`), ignoring case.
fn is_container_type(content_type: &str, top: &str) -> bool {
    content_type
        .split_once('/')
        .is_some_and(|(t, _)| t.trim().eq_ignore_ascii_case(top))
}

/// The MIME type an attachment is sent with: `value` when it is a bare
/// `type/subtype` that is not a container, else `application/octet-stream`.
///
/// Attachments are always `base64`, which RFC 2045 and RFC 2046 do not allow
/// for `multipart/*` and `message/*` parts: mail gateways and programs then
/// read such a part differently (some descend into it, some do not), the
/// usual shape of a content-filter bypass. Sending it as opaque
/// `application/octet-stream` is the safer choice than `message/rfc822` in
/// `7bit`/`8bit`, which would need the original's bytes to be valid for that
/// encoding (line lengths, bare CR or LF, NUL) and could still be read as a
/// nested message by a filter.
pub(crate) fn forwarded_content_type(value: &str) -> String {
    match check_content_type(value) {
        Ok(v) if !is_container_type(&v, "multipart") && !is_container_type(&v, "message") => v,
        _ => "application/octet-stream".to_owned(),
    }
}

/// Threading headers, derived from [`DraftLink`] by the engine. Ids without angle
/// brackets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Threading {
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

impl Threading {
    /// Headers for a reply to a message with `message_id` and `references`.
    pub fn reply(message_id: Option<&str>, references: &[String]) -> Self {
        let mut refs: Vec<String> = references.to_vec();
        if let Some(id) = message_id {
            refs.push(id.to_owned());
        }
        Self {
            in_reply_to: message_id.map(str::to_owned),
            references: refs,
        }
    }

    /// Headers for a forward of a message with `message_id`.
    pub fn forward(message_id: Option<&str>) -> Self {
        Self {
            in_reply_to: None,
            references: message_id.map(str::to_owned).into_iter().collect(),
        }
    }
}

/// Values that differ per message: the time and a random token. Fixed in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComposeEnv {
    /// Unix time for the `Date` header.
    pub date: i64,
    /// 32 lowercase hex characters, used in the `Message-ID` and MIME boundaries.
    pub unique: String,
}

impl ComposeEnv {
    /// The current time and fresh randomness.
    pub fn now() -> Result<Self> {
        let date = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let mut bytes = [0u8; 16];
        crate::tls::random_bytes(&mut bytes)?;
        let mut unique = String::with_capacity(32);
        for b in bytes {
            let _ = write!(unique, "{b:02x}");
        }
        Ok(Self { date, unique })
    }
}

/// A composed message, ready for SMTP.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Composed {
    /// `Message-ID` without angle brackets.
    pub message_id: String,
    /// `MAIL FROM` address.
    pub envelope_from: String,
    /// `RCPT TO` addresses: To, Cc and Bcc, without duplicates.
    pub recipients: Vec<String>,
    /// The message as transmitted (no `Bcc` header), CRLF line endings.
    pub raw: Vec<u8>,
    /// The copy for the Sent folder: like `raw`, plus a `Bcc` header if there were
    /// blind copies.
    pub sent_copy: Vec<u8>,
    /// Whether the message contains non-ASCII addresses (needs `SMTPUTF8`).
    pub smtputf8: bool,
}

impl std::fmt::Debug for Composed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Composed")
            .field("message_id", &self.message_id)
            .field("recipients", &self.recipients.len())
            .field("size", &self.raw.len())
            .field("smtputf8", &self.smtputf8)
            .finish_non_exhaustive()
    }
}

/// A MIME part being built.
enum Node {
    Leaf {
        headers: String,
        body: String,
    },
    Multi {
        subtype: &'static str,
        parts: Vec<Node>,
    },
}

fn text_leaf(subtype: &str, text: &str) -> Node {
    let text = crlf(text);
    let encoding = choose_text_encoding(&text);
    let body = match encoding {
        TextEncoding::SevenBit => text,
        TextEncoding::QuotedPrintable => quoted_printable(&text),
        TextEncoding::Base64 => base64_lines(text.as_bytes()),
    };
    Node::Leaf {
        headers: format!(
            "Content-Type: text/{subtype}; charset=utf-8\r\n\
             Content-Transfer-Encoding: {}\r\n",
            encoding.name()
        ),
        body,
    }
}

fn check_content_type(value: &str) -> Result<String> {
    let token_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    };
    match value.split_once('/') {
        Some((ty, sub)) if token_ok(ty) && token_ok(sub) => Ok(value.to_ascii_lowercase()),
        _ => Err(Error::InvalidDraft {
            field: "attachments.content_type",
            reason: "must be a MIME type such as application/pdf, without parameters".into(),
        }),
    }
}

fn attachment_leaf(attachment: &OutgoingAttachment) -> Result<Node> {
    check_text("attachments.filename", &attachment.filename, false)?;
    // Invisible formatting characters (bidirectional controls can disguise an
    // extension) never reach the recipient, whoever chose the name.
    let filename: String = attachment
        .filename
        .chars()
        .filter(|c| !crate::file_name::is_invisible(*c))
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let filename = filename.trim().to_owned();
    if filename.is_empty() || filename.chars().count() > MAX_FILENAME {
        return Err(Error::InvalidDraft {
            field: "attachments.filename",
            reason: format!("must be 1 to {MAX_FILENAME} characters"),
        });
    }
    check_content_type(&attachment.content_type)?;
    // Sent as base64, so never as a container type (see `forwarded_content_type`).
    let content_type = forwarded_content_type(&attachment.content_type);
    let mut headers = String::new();
    fold(
        &mut headers,
        "Content-Type",
        &with_params(&content_type, &[parameter("name", &filename)]),
    );
    fold(
        &mut headers,
        "Content-Disposition",
        &with_params("attachment", &[parameter("filename", &filename)]),
    );
    headers.push_str("Content-Transfer-Encoding: base64\r\n");
    Ok(Node::Leaf {
        headers,
        body: base64_lines(&attachment.data),
    })
}

/// A picture shown in the text: its type from its bytes, `inline`, and its
/// Content-ID. The engine checked and cleaned it before
/// ([`pictures::prepare_pictures`]); the checks here only keep a header from
/// being broken.
fn picture_leaf(picture: &pictures::OutgoingPicture) -> Result<Node> {
    let Some(content_type) = crate::html::raster_type(&picture.data) else {
        return Err(Error::Internal("a picture that is not a picture".into()));
    };
    if !pictures::kept_content_id_ok(&picture.content_id) {
        return Err(Error::Internal(
            "a picture with an unusable Content-ID".into(),
        ));
    }
    let filename: String = picture
        .filename
        .chars()
        .filter(|c| !c.is_control() && !crate::file_name::is_invisible(*c))
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .take(MAX_FILENAME)
        .collect();
    let filename = if filename.trim().is_empty() {
        "picture".to_owned()
    } else {
        filename.trim().to_owned()
    };
    let mut headers = String::new();
    fold(
        &mut headers,
        "Content-Type",
        &with_params(content_type, &[parameter("name", &filename)]),
    );
    fold(
        &mut headers,
        "Content-Disposition",
        &with_params("inline", &[parameter("filename", &filename)]),
    );
    fold(
        &mut headers,
        "Content-ID",
        &[format!("<{}>", picture.content_id)],
    );
    headers.push_str("Content-Transfer-Encoding: base64\r\n");
    Ok(Node::Leaf {
        headers,
        body: base64_lines(&picture.data),
    })
}

/// Writes a node's headers to `head` and its body to `body`.
fn render(node: &Node, unique: &str, counter: &mut u32, head: &mut String, body: &mut String) {
    match node {
        Node::Leaf { headers, body: b } => {
            head.push_str(headers);
            body.push_str(b);
        }
        Node::Multi { subtype, parts } => {
            *counter += 1;
            // `=_` never occurs in quoted-printable or base64 output, and text sent as
            // 7bit never contains it (see `choose_text_encoding`).
            let boundary = format!("=_wemailit_{unique}_{counter}");
            let _ = write!(
                head,
                "Content-Type: multipart/{subtype};\r\n boundary=\"{boundary}\"\r\n"
            );
            for part in parts {
                let _ = write!(body, "--{boundary}\r\n");
                let mut part_head = String::new();
                let mut part_body = String::new();
                render(part, unique, counter, &mut part_head, &mut part_body);
                body.push_str(&part_head);
                body.push_str("\r\n");
                body.push_str(&part_body);
            }
            let _ = write!(body, "--{boundary}--\r\n");
        }
    }
}

fn check_name(field: &'static str, name: Option<&str>) -> Result<()> {
    if let Some(name) = name {
        check_text(field, name, true)?;
        if name.chars().count() > MAX_NAME {
            return Err(Error::InvalidDraft {
                field,
                reason: format!("display name longer than {MAX_NAME} characters"),
            });
        }
    }
    Ok(())
}

/// Header tokens for an address list, with commas between mailboxes.
fn address_tokens(list: &[EmailAddress]) -> Vec<String> {
    let mut tokens = Vec::new();
    for (i, a) in list.iter().enumerate() {
        let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        if let Some(name) = name {
            tokens.extend(phrase(name));
            tokens.push(format!("<{}>", a.address));
        } else {
            tokens.push(a.address.clone());
        }
        if i + 1 < list.len() {
            if let Some(last) = tokens.last_mut() {
                last.push(',');
            }
        }
    }
    tokens
}

/// Whether a stored message id can be written as `<id>` safely.
fn usable_msg_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 250
        && id
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '<' && c != '>')
}

/// Checks every address and header value; returns the envelope recipients. A
/// draft being saved (`need_recipients` false) may have none.
fn validate(draft: &Draft, from: &EmailAddress, need_recipients: bool) -> Result<Vec<String>> {
    check_address("from", &from.address)?;
    check_name("from", from.name.as_deref())?;
    for (field, list) in [
        ("to", &draft.to),
        ("cc", &draft.cc),
        ("bcc", &draft.bcc),
        ("reply_to", &draft.reply_to),
    ] {
        for a in list {
            check_address(field, &a.address)?;
            check_name(field, a.name.as_deref())?;
        }
    }
    check_text("subject", &draft.subject, true)?;

    let mut recipients: Vec<String> = Vec::new();
    for a in draft.to.iter().chain(&draft.cc).chain(&draft.bcc) {
        if !recipients
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&a.address))
        {
            recipients.push(a.address.clone());
        }
    }
    if recipients.is_empty() && need_recipients {
        return Err(Error::InvalidDraft {
            field: "to",
            reason: "at least one recipient is needed".into(),
        });
    }
    Ok(recipients)
}

/// Writes `In-Reply-To` and `References`. Unusable ids are dropped; long
/// `References` keep the first id and the most recent ones.
fn threading_headers(out: &mut String, threading: &Threading) {
    if let Some(parent) = threading
        .in_reply_to
        .as_deref()
        .filter(|i| usable_msg_id(i))
    {
        fold(out, "In-Reply-To", &[format!("<{parent}>")]);
    }
    let mut references: Vec<&String> = threading
        .references
        .iter()
        .filter(|r| usable_msg_id(r))
        .collect();
    references.dedup();
    if references.len() > MAX_REFERENCES {
        let tail = references.split_off(references.len() - (MAX_REFERENCES - 1));
        references.truncate(1);
        references.extend(tail);
    }
    if !references.is_empty() {
        let tokens: Vec<String> = references.iter().map(|r| format!("<{r}>")).collect();
        fold(out, "References", &tokens);
    }
}

/// An iCalendar part of an iMIP message (RFC 6047) the engine itself makes
/// (an answer to an invitation): never from a client's draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalendarPart {
    /// The iTIP method (`REPLY`).
    pub method: &'static str,
    /// The `VCALENDAR` text (CRLF lines, folded).
    pub text: String,
}

/// Builds the message. Validates every address and header value first.
#[cfg(test)]
pub(crate) fn compose(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &Threading,
    env: &ComposeEnv,
) -> Result<Composed> {
    compose_with(draft, identity, threading, env, None)
}

/// [`compose`], with an iMIP calendar part as the alternative of the text
/// (`multipart/alternative` of `text/plain` and `text/calendar;
/// method=…`), as RFC 6047 sends an answer to an invitation.
pub(crate) fn compose_with(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &Threading,
    env: &ComposeEnv,
    calendar: Option<&CalendarPart>,
) -> Result<Composed> {
    build(draft, identity, threading, env, calendar, None)
}

/// What makes a stored message a WeMailIt draft: its own id and revision
/// (`X-WeMailIt-Draft-Id`, `X-WeMailIt-Draft-Rev`) and, for a forward, the
/// original's `Message-ID` (`X-Forwarded-Message-Id`, a header other mail
/// programs use too). None of these is ever in a message that is sent: a send
/// composes the message afresh, with a new `Message-ID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftHeaders {
    /// 32 lowercase hex digits ([`crate::imap::session::is_draft_id`]).
    pub draft_id: String,
    /// Counts up on every save, from 1.
    pub revision: u32,
    /// The forwarded original's `Message-ID`, without angle brackets.
    pub forwarded: Option<String>,
    /// For a scheduled draft (Send Later, D4): when it is sent, Unix seconds
    /// ([`crate::later::SEND_AT_HEADER`]). Only a mark for other devices and
    /// for the person: what is sent and when is decided by the store's record.
    pub send_at: Option<i64>,
}

/// Builds a draft to save in the Drafts folder: the same message writer as
/// sending (every address and header value checked the same way), with Bcc
/// kept (the copy is the person's own, like the Sent copy), no recipient
/// required, and the [`DraftHeaders`]. The result's `sent_copy` is the message
/// to store; it gets its own new `Message-ID`.
pub(crate) fn compose_draft(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &Threading,
    env: &ComposeEnv,
    headers: &DraftHeaders,
) -> Result<Composed> {
    if !crate::imap::session::is_draft_id(&headers.draft_id) {
        return Err(Error::Internal(
            "a draft id that is not 32 hex digits".into(),
        ));
    }
    build(draft, identity, threading, env, None, Some(headers))
}

#[allow(clippy::too_many_lines)] // the message, part by part, read top to bottom
fn build(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &Threading,
    env: &ComposeEnv,
    calendar: Option<&CalendarPart>,
    draft_headers: Option<&DraftHeaders>,
) -> Result<Composed> {
    let from = draft.from.as_ref().unwrap_or(identity);
    let recipients = validate(draft, from, draft_headers.is_none())?;

    // Body.
    let mut body_node = match (&draft.html, calendar) {
        (_, Some(part)) => {
            let Node::Leaf { headers, body } = text_leaf("plain", &part.text) else {
                return Err(Error::Internal("a calendar part".into()));
            };
            let headers = headers.replacen(
                "Content-Type: text/plain; charset=utf-8",
                &format!(
                    "Content-Type: text/calendar; charset=utf-8; method={}",
                    part.method
                ),
                1,
            );
            Node::Multi {
                subtype: "alternative",
                parts: vec![
                    text_leaf("plain", &draft.text),
                    Node::Leaf { headers, body },
                ],
            }
        }
        (Some(html), None) => {
            // A sent message never carries the signature's marker (D7); a
            // saved draft keeps it, so it can be opened again in one piece.
            let html = if draft_headers.is_none() {
                crate::signatures::without_signature_marker(html)
            } else {
                std::borrow::Cow::Borrowed(html.as_str())
            };
            let mut html_node = text_leaf("html", &html);
            if !draft.pictures.is_empty() {
                let mut parts = vec![html_node];
                for p in &draft.pictures {
                    parts.push(picture_leaf(p)?);
                }
                // RFC 2387: the type of the root part (the HTML, first).
                html_node = Node::Multi {
                    subtype: "related;\r\n type=\"text/html\"",
                    parts,
                };
            }
            Node::Multi {
                subtype: "alternative",
                parts: vec![text_leaf("plain", &draft.text), html_node],
            }
        }
        (None, None) => text_leaf("plain", &draft.text),
    };
    if draft.html.is_none() && !draft.pictures.is_empty() {
        return Err(Error::InvalidDraft {
            field: "pictures",
            reason: "pictures in the text need the formatted version of the message".into(),
        });
    }
    if !draft.attachments.is_empty() {
        let mut parts = vec![body_node];
        for a in &draft.attachments {
            parts.push(attachment_leaf(a)?);
        }
        body_node = Node::Multi {
            subtype: "mixed",
            parts,
        };
    }
    let mut content_head = String::new();
    let mut body = String::new();
    let mut counter = 0;
    render(
        &body_node,
        &env.unique,
        &mut counter,
        &mut content_head,
        &mut body,
    );

    // Headers.
    let domain = from
        .address
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| d.is_ascii())
        .unwrap_or("localhost");
    let message_id = format!("{}@{}", env.unique, domain.to_ascii_lowercase());

    let mut before_bcc = String::new();
    fold(&mut before_bcc, "Date", &[rfc5322_date(env.date)]);
    fold(
        &mut before_bcc,
        "From",
        &address_tokens(std::slice::from_ref(from)),
    );
    if !draft.to.is_empty() {
        fold(&mut before_bcc, "To", &address_tokens(&draft.to));
    }
    if !draft.cc.is_empty() {
        fold(&mut before_bcc, "Cc", &address_tokens(&draft.cc));
    }
    let mut after_bcc = String::new();
    if !draft.reply_to.is_empty() {
        fold(&mut after_bcc, "Reply-To", &address_tokens(&draft.reply_to));
    }
    fold(&mut after_bcc, "Subject", &unstructured(&draft.subject));
    fold(&mut after_bcc, "Message-ID", &[format!("<{message_id}>")]);
    threading_headers(&mut after_bcc, threading);
    if let Some(h) = draft_headers {
        // The id is 32 hex digits (checked by `compose_draft`), the revision a
        // number and the forwarded id a usable message id: nothing here can
        // break a header line.
        let _ = write!(
            after_bcc,
            "X-WeMailIt-Draft-Id: {}\r\nX-WeMailIt-Draft-Rev: {}\r\n",
            h.draft_id, h.revision
        );
        if let Some(at) = h.send_at {
            // A number: nothing here can break a header line.
            let _ = write!(after_bcc, "{}: {at}\r\n", crate::later::SEND_AT_HEADER);
        }
        if let Some(original) = h.forwarded.as_deref().filter(|i| usable_msg_id(i)) {
            fold(
                &mut after_bcc,
                "X-Forwarded-Message-Id",
                &[format!("<{original}>")],
            );
        }
    }
    after_bcc.push_str("MIME-Version: 1.0\r\n");
    after_bcc.push_str(&content_head);
    after_bcc.push_str("\r\n");

    let assemble = |bcc: &str| {
        let mut raw =
            Vec::with_capacity(before_bcc.len() + bcc.len() + after_bcc.len() + body.len());
        raw.extend_from_slice(before_bcc.as_bytes());
        raw.extend_from_slice(bcc.as_bytes());
        raw.extend_from_slice(after_bcc.as_bytes());
        raw.extend_from_slice(body.as_bytes());
        raw
    };
    let raw = assemble("");
    let sent_copy = if draft.bcc.is_empty() {
        raw.clone()
    } else {
        let mut bcc = String::new();
        fold(&mut bcc, "Bcc", &address_tokens(&draft.bcc));
        assemble(&bcc)
    };
    // Non-ASCII anywhere in the transmitted message or the envelope needs SMTPUTF8.
    let smtputf8 =
        !raw.is_ascii() || !from.address.is_ascii() || recipients.iter().any(|r| !r.is_ascii());
    Ok(Composed {
        message_id,
        envelope_from: from.address.clone(),
        recipients,
        raw,
        sent_copy,
        smtputf8,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod pictures_tests;
