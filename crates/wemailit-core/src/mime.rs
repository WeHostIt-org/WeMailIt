//! MIME parsing on top of `mail-parser`: full message bodies, snippets, RFC 2047
//! header decoding and dates.

use std::collections::HashSet;

use mail_parser::{DateTime, MessageParser, MessagePart, PartKind};

use crate::error::{Error, Result};
use crate::html::{claimed_raster, HtmlLimits, HtmlProblem, MAX_INLINE_PARTS};
use crate::html_worker::HtmlInput;
use crate::model::{Attachment, AttachmentContent, HtmlOutcome, MessageBody, MessageId};
use crate::thread::clean_message_id;

/// Maximum snippet length in bytes.
pub(crate) const SNIPPET_LEN: usize = 200;

/// A parsed full message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedMessage {
    pub body: MessageBody,
    pub has_attachments: bool,
    pub snippet: Option<String>,
}

/// Parses a complete RFC 5322 message: text and HTML bodies (charset-decoded) and the
/// attachment list.
pub(crate) fn parse_message(message_id: MessageId, raw: &[u8]) -> Result<ParsedMessage> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;

    let texts: Vec<String> = message
        .text_body()
        .filter(|p| matches!(p.kind(), PartKind::Text))
        .filter_map(|p| p.text().map(std::borrow::Cow::into_owned))
        .collect();
    let text = if texts.is_empty() {
        message.body_text(0).map(std::borrow::Cow::into_owned)
    } else {
        Some(texts.join("\n"))
    };
    let html = message
        .html_body()
        .find(|p| matches!(p.kind(), PartKind::Html))
        .and_then(|p| p.text().map(std::borrow::Cow::into_owned));

    let attachments: Vec<Attachment> = message
        .attachments()
        .enumerate()
        .map(|(index, part)| attachment_of(index, &part))
        .collect();
    let has_attachments = attachments.iter().any(|a| !a.inline);
    let snippet = message
        .body_preview(SNIPPET_LEN)
        .map(|s| tidy_snippet(&s))
        .filter(|s| !s.is_empty());

    Ok(ParsedMessage {
        body: MessageBody {
            message_id,
            text,
            html,
            attachments,
        },
        has_attachments,
        snippet,
    })
}

/// The listing entry of attachment `index` (as numbered by `attachments()`).
pub(crate) fn attachment_of(index: usize, part: &MessagePart<'_>) -> Attachment {
    Attachment {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        filename: part.attachment_name().map(str::to_owned),
        content_type: content_type_of(part),
        size: u64::try_from(part.decoded_len()).unwrap_or(u64::MAX),
        inline: part.is_inline(),
        content_id: part.content_id().and_then(clean_message_id),
    }
}

/// The attachments of the complete message `raw` at `requested` (indices as
/// numbered by [`parse_message`]), ready to forward, from **one** parse.
///
/// Every entry is checked against the listing first, before anything is
/// decoded ([`crate::compose::check_forward_attachments`]: a forwardable file
/// within `each_limit`). Then each part is decoded in turn and the decoded
/// sizes are added up as they come: the work stops at the first part over
/// `each_limit` (a size estimate can be low for malformed input) or as soon as
/// the total is over `room`, the bytes the draft has left.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed,
/// [`Error::ForwardRefused`] for entries that are not forwardable files, are
/// named twice or are over `each_limit`, [`Error::InvalidDraft`] (`draft`)
/// when the files do not fit into `room`.
pub(crate) fn forwarded_parts(
    raw: &[u8],
    requested: &[u32],
    each_limit: usize,
    room: usize,
) -> Result<Vec<crate::compose::OutgoingAttachment>> {
    take_parts(
        raw,
        requested,
        each_limit,
        room,
        crate::compose::forwardable,
    )
}

/// [`forwarded_parts`] for a saved draft's own files
/// ([`crate::Draft::kept_attachments`]): every attachment of the copy can be
/// kept, inline ones too (a draft of another program may show them by `cid:`;
/// kept, they become ordinary attachments). Problems are reported by place in
/// `requested` as [`Error::ForwardRefused`] too; the engine relabels them.
pub(crate) fn kept_parts(
    raw: &[u8],
    requested: &[u32],
    each_limit: usize,
    room: usize,
) -> Result<Vec<crate::compose::OutgoingAttachment>> {
    take_parts(raw, requested, each_limit, room, |_| true)
}

/// The pictures in the text of a saved draft ([`crate::Draft::kept_pictures`])
/// from the complete copy `raw`, from **one** parse, with their own
/// Content-ID: each named part must have a usable Content-ID and at most
/// [`MAX_PICTURE_BYTES`](crate::compose::pictures::MAX_PICTURE_BYTES)
/// (checked before it is decoded), and together they must fit `room`.
/// Whether each is a picture is checked afterwards, with the new ones
/// ([`crate::compose::pictures::prepare_pictures`]).
///
/// # Errors
///
/// [`Error::Mime`] for a copy that cannot be parsed,
/// [`Error::PictureRefused`] (kept) for an entry the copy does not have as a
/// part with a Content-ID, named twice or too large, [`Error::InvalidDraft`]
/// (`draft`) when they do not fit into `room`.
pub(crate) fn kept_pictures(
    raw: &[u8],
    requested: &[crate::compose::pictures::KeptPicture],
    room: usize,
) -> Result<Vec<crate::compose::pictures::OutgoingPicture>> {
    use crate::compose::pictures::{
        kept_content_id_ok, OutgoingPicture, PictureProblem, MAX_PICTURE_BYTES,
    };
    let refused = |place: usize, problem: PictureProblem| Error::PictureRefused {
        kept: true,
        place,
        problem,
    };
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let parts: Vec<MessagePart<'_>> = message.attachments().collect();
    let mut seen = HashSet::new();
    let mut used = 0usize;
    let mut out = Vec::with_capacity(requested.len());
    for (place, kept) in requested.iter().enumerate() {
        if !seen.insert(kept.index) {
            return Err(refused(place, PictureProblem::Duplicate));
        }
        let Some(part) = usize::try_from(kept.index).ok().and_then(|i| parts.get(i)) else {
            return Err(refused(place, PictureProblem::NotFound));
        };
        let Some(content_id) = part
            .content_id()
            .and_then(clean_message_id)
            .filter(|id| kept_content_id_ok(id))
        else {
            return Err(refused(place, PictureProblem::NotFound));
        };
        if part.decoded_len() > MAX_PICTURE_BYTES {
            return Err(refused(place, PictureProblem::TooLarge));
        }
        let data = part.decoded().into_owned();
        if data.len() > MAX_PICTURE_BYTES {
            return Err(refused(place, PictureProblem::TooLarge));
        }
        used = used.saturating_add(data.len());
        if used > room {
            return Err(Error::InvalidDraft {
                field: "draft",
                reason: "with the pictures of the saved draft the message is over the size \
                         limit"
                    .into(),
            });
        }
        out.push(OutgoingPicture {
            content_id,
            filename: part.attachment_name().unwrap_or_default().to_owned(),
            data,
            keep_details: kept.keep_details,
        });
    }
    Ok(out)
}

fn take_parts(
    raw: &[u8],
    requested: &[u32],
    each_limit: usize,
    room: usize,
    accept: fn(&Attachment) -> bool,
) -> Result<Vec<crate::compose::OutgoingAttachment>> {
    use crate::compose::{check_parts, forwarded_content_type, forwarded_filename, ForwardProblem};
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let parts: Vec<MessagePart<'_>> = message.attachments().collect();
    let listing: Vec<Attachment> = parts
        .iter()
        .enumerate()
        .map(|(index, part)| attachment_of(index, part))
        .collect();
    let (problems, total) = check_parts(&listing, requested, each_limit, accept);
    if !problems.is_empty() {
        return Err(Error::ForwardRefused(problems));
    }
    let over_room = |size: usize| Error::InvalidDraft {
        field: "draft",
        reason: format!(
            "with the original's attachments ({size} bytes or more) the message is over the \
             size limit"
        ),
    };
    if u64::try_from(room).is_ok_and(|room| total > room) {
        return Err(over_room(usize::try_from(total).unwrap_or(usize::MAX)));
    }
    let mut used = 0usize;
    let mut out = Vec::with_capacity(requested.len());
    for (place, index) in requested.iter().enumerate() {
        // Checked above: every entry names a part of `parts`.
        let Some(part) = usize::try_from(*index).ok().and_then(|i| parts.get(i)) else {
            return Err(Error::ForwardRefused(vec![(
                place,
                ForwardProblem::NotFound,
            )]));
        };
        let data = part.decoded().into_owned();
        if data.len() > each_limit {
            return Err(Error::ForwardRefused(vec![(
                place,
                ForwardProblem::TooLarge,
            )]));
        }
        used = used.saturating_add(data.len());
        if used > room {
            return Err(over_room(used));
        }
        let content_type = content_type_of(part);
        out.push(crate::compose::OutgoingAttachment {
            filename: forwarded_filename(part.attachment_name(), &content_type),
            content_type: forwarded_content_type(&content_type),
            data,
        });
    }
    Ok(out)
}

/// The lower-case `type/subtype` of a part (`application/octet-stream` without one).
pub(crate) fn content_type_of(part: &MessagePart<'_>) -> String {
    part.content_type().map_or_else(
        || "application/octet-stream".to_owned(),
        |ct| match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub).to_ascii_lowercase(),
            None => ct.ctype().to_ascii_lowercase(),
        },
    )
}

/// The decoded content of attachment `index` (as numbered by [`parse_message`]) of a
/// complete message; `None` if it has no such attachment.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed,
/// [`Error::AttachmentTooLarge`] when the decoded attachment is larger than
/// `limit` bytes (checked before it is decoded).
pub(crate) fn extract_attachment(
    raw: &[u8],
    index: u32,
    limit: usize,
) -> Result<Option<AttachmentContent>> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let Some(part) = usize::try_from(index)
        .ok()
        .and_then(|i| message.attachments().nth(i))
    else {
        return Ok(None);
    };
    let size = part.decoded_len();
    if size > limit {
        return Err(Error::AttachmentTooLarge {
            size: u64::try_from(size).unwrap_or(u64::MAX),
            limit: u64::try_from(limit).unwrap_or(u64::MAX),
        });
    }
    let data = part.decoded().into_owned();
    // `decoded_len` may estimate malformed input; the decoded bytes decide.
    if data.len() > limit {
        return Err(Error::AttachmentTooLarge {
            size: u64::try_from(data.len()).unwrap_or(u64::MAX),
            limit: u64::try_from(limit).unwrap_or(u64::MAX),
        });
    }
    Ok(Some(AttachmentContent {
        index,
        filename: part.attachment_name().map(str::to_owned),
        content_type: content_type_of(&part),
        data,
    }))
}

/// The HTML part of a complete message, sanitised for display with its inline
/// raster image parts embedded (see [`crate::html`]).
///
/// The size limit is checked on the decoded part before it is copied; inline
/// image parts are collected only while they fit the image limits and only
/// when their bytes are PNG, JPEG, GIF or WebP.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed.
pub(crate) fn sanitized_html(
    raw: &[u8],
    remote: Vec<(String, Vec<u8>)>,
    limits: HtmlLimits,
    deadline: std::time::Instant,
) -> Result<HtmlOutcome> {
    Ok(match prepare_html(raw, limits, deadline)? {
        HtmlPrepared::Done(outcome) => outcome,
        HtmlPrepared::Sanitise(mut input) => {
            input.remote = remote;
            match crate::html::sanitize_with(
                &input.html,
                input.inline,
                input.remote,
                limits,
                deadline,
            ) {
                Ok(safe) => HtmlOutcome::Shown(safe),
                Err(problem) => HtmlOutcome::NotShown(problem),
            }
        }
    })
}

/// What [`prepare_html`] found: an outcome already, or the sanitiser's input.
#[derive(Debug)]
pub(crate) enum HtmlPrepared {
    /// No HTML part, or one refused before sanitising.
    Done(HtmlOutcome),
    /// The HTML part and the inline image parts, for [`crate::html::sanitize`]
    /// (in this process or in a worker, see [`crate::html_worker`]).
    Sanitise(HtmlInput),
}

/// The MIME half of [`sanitized_html`]: parses the message and collects the
/// HTML part and its inline raster image parts, or the outcome when there is
/// nothing to sanitise (no HTML part, too large, past the deadline).
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed.
pub(crate) fn prepare_html(
    raw: &[u8],
    limits: HtmlLimits,
    deadline: std::time::Instant,
) -> Result<HtmlPrepared> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let Some(part) = message
        .html_body()
        .find(|p| matches!(p.kind(), PartKind::Html))
    else {
        return Ok(HtmlPrepared::Done(HtmlOutcome::NoHtml));
    };
    let not_shown = |problem| Ok(HtmlPrepared::Done(HtmlOutcome::NotShown(problem)));
    if part.decoded_len() > limits.max_html_bytes {
        return not_shown(HtmlProblem::TooLarge);
    }
    if std::time::Instant::now() >= deadline {
        return not_shown(HtmlProblem::TimedOut);
    }
    let html = part.text().unwrap_or_default();
    // The sanitiser's first check, made here so that a worker is not started
    // for it.
    if html.len() > limits.max_html_bytes {
        return not_shown(HtmlProblem::TooLarge);
    }
    // In message order; the first part with a Content-ID wins. At most
    // `MAX_INLINE_PARTS` parts with a Content-ID are looked at.
    let mut inline: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0usize;
    for part in message
        .attachments()
        .filter(|p| p.content_id().is_some())
        .take(MAX_INLINE_PARTS)
    {
        let Some(id) = part.content_id().and_then(clean_message_id) else {
            continue;
        };
        let size = part.decoded_len();
        if size > limits.max_image_bytes || total.saturating_add(size) > limits.max_images_total {
            continue;
        }
        let data = part.decoded();
        // Only a picture whose bytes are the type it claims (the picture
        // list applies the same rule, `pictures::list_pictures`).
        if data.len() > limits.max_image_bytes
            || claimed_raster(&content_type_of(&part), &data).is_none()
        {
            continue;
        }
        if seen.insert(id.to_ascii_lowercase()) {
            total = total.saturating_add(data.len());
            inline.push((id, data.into_owned()));
        }
    }
    if std::time::Instant::now() >= deadline {
        return not_shown(HtmlProblem::TimedOut);
    }
    Ok(HtmlPrepared::Sanitise(HtmlInput {
        html: html.into_owned(),
        inline,
        remote: Vec::new(),
    }))
}

/// What the sync extracts from the partial header and body fetched with each new
/// message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PartialInfo {
    pub references: Vec<String>,
    pub snippet: Option<String>,
}

/// Builds a snippet and the `References` list from selected header fields and the
/// first bytes of the body text (which may be cut mid-way).
pub(crate) fn parse_partial(header_fields: &[u8], text_prefix: &[u8]) -> PartialInfo {
    let mut raw = Vec::with_capacity(header_fields.len() + text_prefix.len() + 2);
    raw.extend_from_slice(header_fields);
    if !header_fields.ends_with(b"\r\n\r\n") && !header_fields.ends_with(b"\n\n") {
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(text_prefix);
    let Some(message) = MessageParser::new().parse(&raw) else {
        return PartialInfo::default();
    };
    let references = message
        .references()
        .map_or_default(|list| list.iter().filter_map(clean_message_id).collect());
    let snippet = message
        .body_preview(SNIPPET_LEN)
        .map(|s| tidy_snippet(&s))
        .filter(|s| !s.is_empty());
    PartialInfo {
        references,
        snippet,
    }
}

/// A stored draft read back for the composer ([`crate::OwnerHandle::open_draft`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DraftContent {
    pub from: Option<crate::model::EmailAddress>,
    pub to: Vec<crate::model::EmailAddress>,
    pub cc: Vec<crate::model::EmailAddress>,
    pub bcc: Vec<crate::model::EmailAddress>,
    pub subject: String,
    pub text: String,
    /// The HTML part, as stored (the caller decides what may leave the engine).
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// The WeMailIt draft headers ([`crate::imap::session::DraftMarks`]).
    pub marks: crate::imap::session::DraftMarks,
    /// `In-Reply-To` (the first id), without angle brackets: a reply.
    pub in_reply_to: Option<String>,
    /// `X-Forwarded-Message-Id`, without angle brackets: a forward.
    pub forwarded: Option<String>,
    /// The message is encrypted or signed in a form WeMailIt cannot rebuild
    /// (`multipart/encrypted`, `multipart/signed`, S/MIME): it opens read-only.
    pub sealed: bool,
}

/// At most this many addresses are read from each address field of a draft.
const MAX_DRAFT_ADDRESSES: usize = 500;

/// The header block of a complete message (up to the first empty line).
pub(crate) fn header_block(raw: &[u8]) -> &[u8] {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| p + 2))
        .unwrap_or(raw.len());
    &raw[..end]
}

/// Reads a stored draft: its addresses, subject, text, HTML, attachment list,
/// the WeMailIt draft headers and the link to its original.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed.
pub(crate) fn parse_draft(raw: &[u8]) -> Result<DraftContent> {
    use mail_parser::HeaderName;
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let header = header_block(raw);
    let marks = crate::imap::session::DraftMarks::parse(header);
    let list = |a: Option<mail_parser::AddressList<'_>>| -> Vec<crate::model::EmailAddress> {
        a.map_or_else(Vec::new, |a| {
            a.mailboxes()
                .take(MAX_DRAFT_ADDRESSES)
                .filter_map(|m| {
                    let address = m.address()?.trim().to_owned();
                    (!address.is_empty()).then(|| crate::model::EmailAddress {
                        name: m
                            .name()
                            .map(|n| n.trim().to_owned())
                            .filter(|n| !n.is_empty()),
                        address,
                    })
                })
                .collect()
        })
    };
    let raw_value = |name: HeaderName<'static>| {
        message
            .headers()
            .get(name)
            .map(|v| String::from_utf8_lossy(v.raw_value()).to_string())
    };
    let forwarded = header_values(header, "x-forwarded-message-id")
        .into_iter()
        .next()
        .and_then(|v| crate::thread::parse_message_ids(&v, 1).into_iter().next());
    let in_reply_to = raw_value(HeaderName::InReplyTo)
        .and_then(|v| crate::thread::parse_message_ids(&v, 1).into_iter().next());
    let top_type = message.content_type().map_or_default(|ct| {
        format!(
            "{}/{}",
            ct.ctype().to_ascii_lowercase(),
            ct.subtype().unwrap_or_default().to_ascii_lowercase()
        )
    });
    let sealed = matches!(
        top_type.as_str(),
        "multipart/encrypted"
            | "multipart/signed"
            | "application/pkcs7-mime"
            | "application/x-pkcs7-mime"
    );
    let parsed = parse_message(MessageId(0), raw)?;
    Ok(DraftContent {
        from: list(message.from()).into_iter().next(),
        to: list(message.to()),
        cc: list(message.cc()),
        bcc: list(message.bcc()),
        subject: message.subject().unwrap_or_default().trim().to_owned(),
        text: parsed.body.text.unwrap_or_default(),
        html: parsed.body.html,
        attachments: parsed.body.attachments,
        marks,
        in_reply_to,
        forwarded,
        sealed,
    })
}

/// The unfolded values of every `name:` field (lower case) in a header block.
pub(crate) fn header_values(header: &[u8], name: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(header);
    let mut out: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(v) = current.as_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some(v) = current.take() {
            out.push(v);
        }
        if let Some((n, v)) = line.split_once(':') {
            if n.trim().eq_ignore_ascii_case(name) {
                current = Some(v.trim().to_owned());
            }
        }
    }
    if let Some(v) = current {
        out.push(v);
    }
    out
}

/// The snippet text: whitespace runs made one space, U+0000 made U+FFFD
/// ([`crate::nul_text`]).
fn tidy_snippet(s: &str) -> String {
    crate::nul_text::clean(s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Decodes RFC 2047 encoded words (`=?UTF-8?B?...?=`) in a header value from an IMAP
/// `ENVELOPE`. Bytes that are not valid UTF-8 are replaced, and so is U+0000
/// (raw or encoded, [`crate::nul_text`]).
pub(crate) fn decode_header_text(raw: &[u8]) -> String {
    let cleaned: Vec<u8> = raw
        .iter()
        .map(|&b| if b == b'\r' || b == b'\n' { b' ' } else { b })
        .collect();
    if !cleaned.windows(2).any(|w| w == b"=?") {
        return crate::nul_text::clean(String::from_utf8_lossy(&cleaned).trim().to_owned());
    }
    let mut header = Vec::with_capacity(cleaned.len() + 16);
    header.extend_from_slice(b"Subject: ");
    header.extend_from_slice(&cleaned);
    header.extend_from_slice(b"\r\n\r\n");
    let decoded = MessageParser::new()
        .parse_headers(&header)
        .and_then(|m| m.subject().map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(&cleaned).trim().to_owned());
    crate::nul_text::clean(decoded)
}

/// Parses an RFC 5322 date (`Date` header) to Unix time.
pub(crate) fn parse_rfc822_date(value: &str) -> Option<i64> {
    DateTime::parse_rfc822(value.trim())
        .filter(DateTime::is_valid)
        .map(|d| d.to_timestamp())
}

/// Parses an IMAP `INTERNALDATE` (`17-Jul-1996 02:44:25 -0700`) to Unix time.
pub(crate) fn parse_internal_date(value: &str) -> Option<i64> {
    let value = value.trim();
    let (date, rest) = value.split_once(' ')?;
    let date = date.replace('-', " ");
    parse_rfc822_date(&format!("{date} {}", rest.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTIPART: &[u8] = b"From: Ada <ada@example.org>\r\n\
To: bob@example.org\r\n\
Subject: =?UTF-8?Q?Gr=C3=BC=C3=9Fe?=\r\n\
Message-ID: <m1@example.org>\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: multipart/alternative; boundary=\"b2\"\r\n\
\r\n\
--b2\r\n\
Content-Type: text/plain; charset=iso-8859-1\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Sch=F6ne Gr=FC=DFe\r\n\
--b2\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Sch\xc3\xb6ne Gr\xc3\xbc\xc3\x9fe</p>\r\n\
--b2--\r\n\
--b1\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--b1--\r\n";

    #[test]
    fn parses_multipart_with_charset_and_attachment() {
        let parsed = parse_message(MessageId(1), MULTIPART).unwrap();
        assert_eq!(
            parsed.body.text.as_deref().map(str::trim),
            Some("Schöne Grüße")
        );
        assert!(parsed
            .body
            .html
            .as_deref()
            .unwrap()
            .contains("Schöne Grüße"));
        assert_eq!(parsed.body.attachments.len(), 1);
        let att = &parsed.body.attachments[0];
        assert_eq!(att.filename.as_deref(), Some("report.pdf"));
        assert_eq!(att.content_type, "application/pdf");
        assert_eq!(att.size, 9);
        assert!(!att.inline);
        assert!(parsed.has_attachments);
        assert_eq!(parsed.snippet.as_deref(), Some("Schöne Grüße"));
    }

    /// A base64 `text/html` part keeps its NUL characters through the MIME
    /// parser (so they reach the sanitiser, whose pre-filter drops them).
    #[test]
    fn nul_characters_in_an_html_part_reach_the_sanitiser_and_are_dropped() {
        let raw = b"From: a@example.org\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
PHA+YQAAAGI8L3A+\r\n";
        let message = MessageParser::new().parse(&raw[..]).unwrap();
        let part = message.html_body().next().unwrap();
        assert_eq!(part.text().as_deref(), Some("<p>a\0\0\0b</p>"));
        let limits = crate::engine::EngineLimits::default().html_limits();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        match sanitized_html(raw, Vec::new(), limits, deadline).unwrap() {
            HtmlOutcome::Shown(safe) => assert_eq!(safe.html, "<p>ab</p>"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn decodes_encoded_words() {
        assert_eq!(
            decode_header_text(b"=?UTF-8?Q?Gr=C3=BC=C3=9Fe?= aus Berlin"),
            "Grüße aus Berlin"
        );
        assert_eq!(
            decode_header_text(b"=?iso-8859-1?B?SGFsbG8g/A==?="),
            "Hallo ü"
        );
        assert_eq!(decode_header_text(b"plain"), "plain");
        // U+0000, encoded or raw, cannot be stored (`crate::nul_text`).
        assert_eq!(decode_header_text(b"=?UTF-8?B?QQBC?="), "A\u{FFFD}B");
        assert_eq!(decode_header_text(b"A\0B"), "A\u{FFFD}B");
    }

    #[test]
    fn partial_snippet_and_references() {
        let headers =
            b"References: <a@x>\r\n <b@y>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n";
        let info = parse_partial(headers, b"Hello\r\nthere,   how are you");
        assert_eq!(info.references, vec!["a@x".to_owned(), "b@y".to_owned()]);
        assert_eq!(info.snippet.as_deref(), Some("Hello there, how are you"));
    }

    #[test]
    fn parses_dates() {
        assert_eq!(
            parse_internal_date("17-Jul-1996 02:44:25 -0700"),
            Some(837_596_665)
        );
        assert_eq!(
            parse_internal_date(" 7-Jul-1996 02:44:25 +0000"),
            Some(836_707_465)
        );
        assert_eq!(
            parse_rfc822_date("Wed, 17 Jul 1996 02:44:25 -0700"),
            Some(837_596_665)
        );
        assert_eq!(parse_rfc822_date("garbage"), None);
    }
}
