//! Composing outgoing messages.
//!
//! A [`Draft`] is what a front-end fills in. The engine turns it into an RFC 5322 /
//! MIME message:
//!
//! - `Date` (UTC), a random `Message-ID` on the sender's domain, `MIME-Version`.
//! - Replies get `In-Reply-To` and `References`; forwards get `References`, so both
//!   join the original conversation.
//! - Body structure: a single `text/plain` part; `multipart/alternative` when there is
//!   an HTML body; wrapped in `multipart/mixed` when there are attachments.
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

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::{EmailAddress, MessageId};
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
    /// The message this one replies to or forwards, for threading headers.
    #[serde(default)]
    pub link: Option<DraftLink>,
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
    /// A forward: sets `References`. The original content is not attached
    /// automatically; add it to the body or as an attachment.
    Forward(MessageId),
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
    let filename: String = attachment
        .filename
        .trim()
        .chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    if filename.is_empty() || filename.chars().count() > MAX_FILENAME {
        return Err(Error::InvalidDraft {
            field: "attachments.filename",
            reason: format!("must be 1 to {MAX_FILENAME} characters"),
        });
    }
    let content_type = check_content_type(&attachment.content_type)?;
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

/// Checks every address and header value; returns the envelope recipients.
fn validate(draft: &Draft, from: &EmailAddress) -> Result<Vec<String>> {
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
    if recipients.is_empty() {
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
#[allow(clippy::too_many_lines)] // the message, part by part, read top to bottom
pub(crate) fn compose_with(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &Threading,
    env: &ComposeEnv,
    calendar: Option<&CalendarPart>,
) -> Result<Composed> {
    let from = draft.from.as_ref().unwrap_or(identity);
    let recipients = validate(draft, from)?;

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
        (Some(html), None) => Node::Multi {
            subtype: "alternative",
            parts: vec![text_leaf("plain", &draft.text), text_leaf("html", html)],
        },
        (None, None) => text_leaf("plain", &draft.text),
    };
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
