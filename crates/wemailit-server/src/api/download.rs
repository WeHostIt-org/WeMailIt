//! Downloading attachments:
//! `GET /mail/messages/{messageId}/attachments/{index}`.
//!
//! The route has the mail access class
//! ([`Access::Mail`](super::Access::Mail)) and the same rules as reading a message
//! text (`GET /mail/messages/{messageId}/body`): only the signed-in person's own
//! messages, within the accounts the session may open ([`super::mail::MailScope`]);
//! another person's message, a message the session may not open, a missing message
//! and a missing attachment all answer the same `404 not_found`. Recovery and
//! single sign-on sessions get `403`. Like the text, an attachment of an account
//! whose trust was withdrawn (the administrator changed the server its password was
//! checked against) is still handed out to a WeMailIt-password session when the
//! message is in the body cache, and never to a Mailbox Login session verified by
//! another server; downloading it from the mail server needs the stored password,
//! which is gone (`422 mail_authentication_failed`).
//!
//! # What the engine does
//!
//! The engine takes the complete message from its body cache (where reading the
//! message put it), or downloads it like reading does (`BODY.PEEK[]`, so the
//! message is not marked as read; within the message size limit) and caches it.
//! Nothing else is cached: the decoded attachment exists only in memory for the
//! request, at most `max_attachment_download_size` bytes
//! (`WEMAILIT_MAIL_MAX_ATTACHMENT_MB`, 40 MiB by default; `413
//! message_too_large` above).
//!
//! # Response safety
//!
//! The file name and content type in a message are the sender's, so they are
//! untrusted. The response therefore never lets the browser interpret the file:
//!
//! - `Content-Type: application/octet-stream`, whatever the message says.
//! - `Content-Disposition: attachment` with a sanitised file name
//!   ([`safe_filename`]): control and invisible formatting characters, path
//!   separators and characters Windows refuses become `_`; runs of whitespace
//!   become one space; leading and trailing dots and spaces are removed; a
//!   Windows device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`,
//!   `LPT1`–`LPT9`, with any extension, any case) gets a `_` in front; it is at
//!   most [`MAX_FILENAME_CHARS`] characters (keeping a short extension), trimmed
//!   again after shortening; an empty result is [`FALLBACK_FILENAME`]. The web
//!   client's `safeFileName` does exactly the same; both are tested against
//!   `api/file-name-vectors.json`. It is sent as an ASCII `filename` and an RFC
//!   5987 `filename*` (RFC 6266).
//! - `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`,
//!   `Cross-Origin-Resource-Policy: same-origin` and a `Content-Security-Policy`
//!   with `sandbox` and `default-src 'none'` (the API's policy, which the security
//!   headers layer sets on every API response).
//!
//! # Limits
//!
//! At most [`DOWNLOADS_PER_PERSON`](crate::mail::DOWNLOADS_PER_PERSON) (2)
//! downloads per person and
//! [`MailOptions::download_concurrency`](crate::mail::MailOptions::download_concurrency)
//! (4) server-wide run at once, counted until the response body has been sent;
//! others get `429 mail_busy`. Each holds the message and the attachment in
//! memory, so with the defaults at most 4 × (64 + 40) MiB are held at once. The
//! request has the usual 30-second limit to produce the answer; a client that
//! stops reading the body is disconnected by the write timeout.
//!
//! Sending the body has an absolute deadline: 60 seconds
//! ([`MailOptions::download_send_time`](crate::mail::MailOptions::download_send_time))
//! plus one second per 64 KiB. At the deadline the download stops counting
//! (both counts), the body ends and the connection is closed
//! ([`ResponseDeadline`]), however slowly the client keeps reading. So a slow
//! reader holds a slot for at most about 11 minutes (a 40 MiB attachment), not
//! for hours. The server-wide count is kept until the body is sent (not released
//! once the bytes are in memory): releasing it would let the memory held grow
//! with the number of people (two bodies of up to 40 MiB each per person)
//! instead of staying within the 4 × (64 + 40) MiB above.
//!
//! `GET` never changes anything: no flag is set, nothing is counted except the
//! running downloads above. `HEAD` is answered `405` with `Allow: GET` (it would
//! otherwise fetch and decode the whole attachment to send headers only), and
//! ranges are not supported (`Accept-Ranges: none`; every `GET` sends the whole
//! file).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::future::Future as _;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    extract::{Extension, Path},
    http::{header, HeaderValue, Method, StatusCode},
    response::Response,
};
use hyper::body::{Frame, SizeHint};
use wemailit_core::{ErrorCode as MailCode, MessageId};

use super::error::{ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, not_found, parse_id, DownloadSlot, MailAccess};
use crate::mail::DOWNLOAD_MIN_BYTES_PER_SECOND;
use crate::serve::ResponseDeadline;

/// Largest frame of a download body.
const FRAME_BYTES: usize = 64 * 1024;

/// How long a client gets to take a body of `length` bytes: `base` plus one
/// second per [`DOWNLOAD_MIN_BYTES_PER_SECOND`] (rounded up).
pub fn send_time(base: Duration, length: usize) -> Duration {
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    base + Duration::from_secs(length.div_ceil(DOWNLOAD_MIN_BYTES_PER_SECOND))
}

/// A download's body: the attachment in frames of at most [`FRAME_BYTES`],
/// holding the download slot until the last frame is taken or the deadline
/// passes, whichever is first. At the deadline the slot is released even if
/// nobody polls the body (a timer task), and the next poll ends the body with an
/// error, which closes the connection.
struct DeadlineBody {
    data: Bytes,
    slot: Arc<Mutex<Option<DownloadSlot>>>,
    deadline: Pin<Box<tokio::time::Sleep>>,
    expiry: tokio::task::AbortHandle,
}

impl DeadlineBody {
    fn new(data: Bytes, slot: DownloadSlot, at: tokio::time::Instant) -> Self {
        let slot = Arc::new(Mutex::new(Some(slot)));
        let held = slot.clone();
        let expiry = tokio::spawn(async move {
            tokio::time::sleep_until(at).await;
            release(&held);
        })
        .abort_handle();
        Self {
            data,
            slot,
            deadline: Box::pin(tokio::time::sleep_until(at)),
            expiry,
        }
    }
}

fn release(slot: &Mutex<Option<DownloadSlot>>) {
    drop(
        slot.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take(),
    );
}

impl Drop for DeadlineBody {
    fn drop(&mut self) {
        self.expiry.abort();
        release(&self.slot);
    }
}

impl hyper::body::Body for DeadlineBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        if self.data.is_empty() {
            release(&self.slot);
            return Poll::Ready(None);
        }
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.data = Bytes::new();
            release(&self.slot);
            return Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the download was not taken in time",
            ))));
        }
        let n = self.data.len().min(FRAME_BYTES);
        let frame = self.data.split_to(n);
        Poll::Ready(Some(Ok(Frame::data(frame))))
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(u64::try_from(self.data.len()).unwrap_or(u64::MAX))
    }
}

/// Longest file name sent, in characters.
pub const MAX_FILENAME_CHARS: usize = 120;

/// Longest extension kept when a file name is shortened, in characters.
const MAX_EXTENSION_CHARS: usize = 16;

/// The file name used when a message gives none (or nothing usable).
pub const FALLBACK_FILENAME: &str = "attachment";

/// The content policy of a download (the security headers layer sets the API's
/// policy, which includes both directives, on every API response).
pub const DOWNLOAD_CSP: &str = "sandbox; default-src 'none'";

/// Characters a file name never contains: Unicode format characters that change
/// how a name is displayed (bidirectional controls can disguise an extension),
/// hide in it (zero-width, tag and filler characters) or break it into lines.
/// The web client's `safeFileName` uses the same set.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Whitespace as both sanitisers see it (after control and invisible characters
/// were replaced): Unicode `White_Space`.
fn is_space(c: char) -> bool {
    c.is_whitespace()
}

/// Windows device names, which name a device whatever the extension.
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn trim_name(name: &str) -> &str {
    name.trim_matches(|c: char| c == '.' || is_space(c))
}

/// A file name that is safe to offer for saving (see the module docs).
pub fn safe_filename(raw: Option<&str>) -> String {
    let mut cleaned = String::new();
    let mut in_space = false;
    for c in raw.unwrap_or_default().chars() {
        let c = if c.is_control()
            || is_invisible(c)
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            '_'
        } else {
            c
        };
        if is_space(c) {
            if !in_space {
                cleaned.push(' ');
            }
            in_space = true;
        } else {
            cleaned.push(c);
            in_space = false;
        }
    }
    let trimmed = trim_name(&cleaned);
    let stem = trimmed.split('.').next().unwrap_or_default().trim_end();
    let named = if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    let name = trim_name(&shorten(&named)).to_owned();
    if name.chars().all(|c| c == '_') {
        FALLBACK_FILENAME.to_owned()
    } else {
        name
    }
}

/// At most [`MAX_FILENAME_CHARS`] characters, keeping a short extension.
fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_FILENAME_CHARS {
        return name.to_owned();
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.is_empty() && e.chars().count() <= MAX_EXTENSION_CHARS);
    match extension {
        Some(ext) => {
            let room = MAX_FILENAME_CHARS - ext.chars().count() - 1;
            let stem: String = name.chars().take(room).collect();
            format!(
                "{}.{ext}",
                stem.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            )
        }
        None => name.chars().take(MAX_FILENAME_CHARS).collect(),
    }
}

/// `Content-Disposition: attachment` for a name from [`safe_filename`]: an ASCII
/// `filename` (other characters, quotes and `%` as `_`) and the full name as an
/// RFC 5987 `filename*`.
pub fn content_disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && !matches!(c, '"' | '\\' | '%') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(name.len() * 3);
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(b >> 4)]));
            encoded.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The `OpenAPI` schema of a download: binary data (documentation only).
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
#[schema(value_type = String, format = Binary)]
pub struct AttachmentFile(Vec<u8>);

/// Parses the attachment index of the path: digits only. Anything else is "not
/// found", like an index the message has no attachment at.
fn parse_index(raw: &str) -> ApiResult<u32> {
    if raw.is_empty() || raw.len() > 10 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(not_found());
    }
    raw.parse::<u32>().map_err(|_| not_found())
}

/// Download one attachment of a message.
///
/// Always a download (`Content-Disposition: attachment`) of type
/// `application/octet-stream`, whatever the message says, with a sanitised file
/// name. The message is not marked as read. The body must be taken within 60
/// seconds plus one second per 64 KiB; then the connection is closed. `HEAD`
/// answers `405`; ranges are not supported.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/attachments/{index}",
    tag = "mail",
    security(("session" = [])),
    params(
        ("messageId" = String, Path, description = "Message id"),
        ("index" = String, Path, description = "The attachment's `index` from `GET /mail/messages/{messageId}/body` (0-based)"),
    ),
    responses(
        (status = 200, description = "The attachment, transfer-decoded", content_type = "application/octet-stream", body = AttachmentFile,
            headers(
                ("Content-Disposition" = String, description = "`attachment` with the sanitised file name (`filename` and RFC 5987 `filename*`)"),
                ("X-Content-Type-Options" = String, description = "`nosniff`"),
                ("Cache-Control" = String, description = "`no-store`"),
                ("Accept-Ranges" = String, description = "`none`: ranges are not supported; every request sends the whole file"),
            )),
        (status = 405, description = "`HEAD` is not supported (it would fetch the whole attachment); empty body, `Allow: GET`"),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = super::error::ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session", body = super::error::ApiError),
        (status = 404, description = "`not_found`: no such message of yours, or no such attachment", body = super::error::ApiError),
        (status = 413, description = "`message_too_large`: the attachment (or its message) is larger than this server downloads", body = super::error::ApiError),
        (status = 422, description = "`mail_authentication_failed`: the mail server rejected the stored password, or none is stored", body = super::error::ApiError),
        (status = 429, description = "`mail_busy`: too many downloads at once (yours or the server's), or `rate_limited`: the mail connections are busy", body = super::error::ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = super::error::ApiError),
        (status = 504, description = "`mail_server_timeout`", body = super::error::ApiError),
    )
)]
pub async fn attachment(
    method: Method,
    mail: MailAccess,
    deadline: Option<Extension<ResponseDeadline>>,
    Path((message, index)): Path<(String, String)>,
) -> ApiResult<Response> {
    // `HEAD` would fetch and decode the whole attachment only to drop it: the
    // route answers `GET` only.
    if method == Method::HEAD {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        res.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return Ok(res);
    }
    let id = MessageId(parse_id(&message)?);
    let index = parse_index(&index)?;
    // The single owner-scoped lookup; also tells which account a rejected password
    // belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    let slot = mail.begin_download()?;
    let content = match mail.mail().fetch_attachment(id, index).await {
        Ok(c) => c,
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            return Err(mail.password_rejected(summary.account_id).await);
        }
        Err(e) if e.code == MailCode::TooLarge => {
            return Err(AppError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::MessageTooLarge,
                "This attachment is larger than this server downloads.",
            ));
        }
        Err(e) => return Err(mail_error(&e)),
    };
    let disposition = content_disposition(&safe_filename(content.filename.as_deref()));
    let length = content.data.len();
    // The slot is held by the body, so it counts until the body has been sent,
    // but never past the sending deadline: then the slot is released, the body
    // ends with an error and the connection is closed (the server's write side
    // enforces the same deadline while the client reads slowly).
    let at = tokio::time::Instant::now() + send_time(mail.download_send_time(), length);
    if let Some(Extension(d)) = deadline {
        d.set(at);
    }
    let body = DeadlineBody::new(Bytes::from(content.data), slot, at);
    let mut res = Response::new(Body::new(body));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("content disposition: {e}")))?,
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Ranges are not supported: every request sends the whole file.
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(DOWNLOAD_CSP),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases the web client's `safeFileName` is tested with too.
    #[test]
    fn file_names_are_sanitised_as_the_shared_vectors_say() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../../api/file-name-vectors.json")).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() > 50);
        let mut wrong = Vec::new();
        for case in cases {
            let raw = case[0].as_str();
            let expected = case[1].as_str().unwrap();
            let got = safe_filename(raw);
            if got != expected {
                wrong.push(format!("{raw:?}: {got:?}, expected {expected:?}"));
            }
            assert!(got.chars().count() <= MAX_FILENAME_CHARS, "{got:?}");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn long_names_are_shortened_keeping_the_extension() {
        let long = format!("{}.txt", "l".repeat(300));
        let safe = safe_filename(Some(&long));
        assert_eq!(safe.chars().count(), MAX_FILENAME_CHARS);
        assert!(safe.ends_with("l.txt"), "{safe}");
        let no_ext = "ü".repeat(300);
        assert_eq!(safe_filename(Some(&no_ext)), "ü".repeat(MAX_FILENAME_CHARS));
        let odd_ext = format!("a.{}", "e".repeat(200));
        assert_eq!(
            safe_filename(Some(&odd_ext)).chars().count(),
            MAX_FILENAME_CHARS
        );
    }

    #[test]
    fn disposition_is_rfc_6266_with_an_ascii_fallback() {
        assert_eq!(
            content_disposition("report.pdf"),
            "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
        );
        assert_eq!(
            content_disposition("Grüße 100%.csv"),
            "attachment; filename=\"Gr__e 100_.csv\"; filename*=UTF-8''Gr%C3%BC%C3%9Fe%20100%25.csv"
        );
        // Whatever the name, the header is one valid line.
        for raw in ["evil\r\nX: 1", "a\"b;c=d", "\u{7f}", "名前.txt"] {
            let value = content_disposition(&safe_filename(Some(raw)));
            assert!(HeaderValue::from_str(&value).is_ok(), "{value}");
            assert!(value.is_ascii(), "{value}");
            assert!(value.starts_with("attachment; "), "{value}");
            assert_eq!(value.matches('"').count(), 2, "{value}");
        }
    }

    #[test]
    fn index_must_be_digits() {
        assert_eq!(parse_index("0").unwrap(), 0);
        assert_eq!(parse_index("12").unwrap(), 12);
        assert_eq!(parse_index("4294967295").unwrap(), u32::MAX);
        for bad in [
            "",
            "-1",
            "+1",
            "1.0",
            "a",
            "4294967296",
            "99999999999",
            " 1",
            "%31",
        ] {
            assert!(parse_index(bad).is_err(), "{bad:?}");
        }
    }
}
