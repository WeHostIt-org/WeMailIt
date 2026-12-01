//! Pictures in mail, the reading half: the pictures sent inside a message
//! (its parts with a `Content-ID`), what is known of each from its own bytes,
//! the senders whose remote images a person chose to always load, and the
//! ZIP of Save All.
//!
//! - **What is listed.** The parts of the message with a `Content-ID` that
//!   are pictures by their bytes (PNG, JPEG, GIF, WebP: [`raster_type`]) or
//!   declare an `image/` type (SVG and others are listed as not shown; their
//!   bytes are never opened), in message order, at most [`MAX_PICTURES`]. A
//!   `Content-ID` named twice is listed once. The type shown is the one the
//!   bytes have, never the declared one.
//! - **Shown or not.** Worked out exactly as the display does
//!   ([`crate::mime::prepare_html`]): the pictures that fit the display
//!   limits in message order are shown; the others that fit
//!   [`LARGE_PICTURE_BYTES`] each and [`LARGE_PICTURES_TOTAL`] together are
//!   "not shown yet" (Show Large Pictures shows them); the rest are too large.
//!   A picture whose header declares more than the size limits of
//!   [`crate::html_image`] is too big to show, one whose header cannot be
//!   read is unreadable. None of this decodes a picture.
//! - **Descriptions** are the `alt` text the message's HTML gives the
//!   picture's `cid:` image, cleaned of control and invisible characters and
//!   cut at [`MAX_DESCRIPTION_CHARS`].
//! - **Always load from a sender** ([`verified_sender`]) is offered only
//!   for a sender the person's own receiving server verified: the topmost
//!   `Authentication-Results` header (the one the last server added) must
//!   name the account's mail host as its `authserv-id` and say `dmarc=pass`
//!   for the `From` domain, or `dkim=pass` for a signing domain aligned
//!   with it; a message with no or several `From` addresses, or any
//!   `dmarc=fail`, is never verified. Never in Junk.
//! - **Save All** ([`store_zip`]) writes a ZIP that only stores (no
//!   compression, so nothing is ever decompressed), with entry names made
//!   safe ([`crate::file_name::safe_filename`]) and unique, at most
//!   [`MAX_PICTURES`] entries and [`MAX_ARCHIVE_BYTES`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token as HtmlToken, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use mail_parser::{MessageParser, PartKind};

use crate::error::{Error, Result};
use crate::file_name::{is_invisible, safe_filename};
use crate::html::image::{inspect, Inspected};
use crate::html::{content_id_of, raster_type, MAX_INLINE_PARTS};
use crate::mime::{content_type_of, header_block, header_values};
use crate::model::{AccountId, MessageId};
use crate::thread::clean_message_id;

/// Largest picture Show Large Pictures shows (decoded bytes).
pub const LARGE_PICTURE_BYTES: usize = 15 * 1024 * 1024;

/// Most bytes of all pictures of one message Show Large Pictures shows.
pub const LARGE_PICTURES_TOTAL: usize = 40 * 1024 * 1024;

/// Most pictures listed for one message (and entries in a Save All ZIP).
pub const MAX_PICTURES: usize = MAX_INLINE_PARTS;

/// Most bytes of pictures in one Save All ZIP (the pictures' own bytes).
pub const MAX_ARCHIVE_BYTES: usize = 40 * 1024 * 1024;

/// Longest description kept, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 250;

/// Most `<img>` descriptions read from one message's HTML.
const MAX_DESCRIBED: usize = 4 * MAX_PICTURES;

/// What a picture is, by its bytes (or, for one never opened, by its
/// declared type).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureKind {
    /// PNG (also animated).
    Png,
    /// JPEG.
    Jpeg,
    /// GIF (also animated).
    Gif,
    /// WebP (not animated).
    Webp,
    /// SVG: never shown or opened (it can carry scripts).
    Svg,
    /// Another declared `image/` type.
    Other,
}

impl PictureKind {
    /// The short name shown, e.g. `PNG`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::Webp => "WebP",
            Self::Svg => "SVG",
            Self::Other => "Other",
        }
    }

    /// The content type a picture of this kind is served as: one of the four
    /// raster types, or `None` (served as `application/octet-stream`).
    pub fn content_type(self) -> Option<&'static str> {
        match self {
            Self::Png => Some("image/png"),
            Self::Jpeg => Some("image/jpeg"),
            Self::Gif => Some("image/gif"),
            Self::Webp => Some("image/webp"),
            Self::Svg | Self::Other => None,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Svg => "svg",
            Self::Other => "bin",
        }
    }

    fn of_raster(mime: &str) -> Option<Self> {
        match mime {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/webp" => Some(Self::Webp),
            _ => None,
        }
    }
}

/// Whether a picture is shown in the message, and if not why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureState {
    /// Shown in the message as it opens.
    Shown,
    /// Held back for its size: Show Large Pictures shows it.
    Large,
    /// Larger than Show Large Pictures shows; Save Picture still saves it.
    TooLarge,
    /// Its header declares more pixels than WeMailIt shows.
    TooBig,
    /// A type WeMailIt never shows (SVG, others).
    NotPicture,
    /// Its bytes could not be read as the picture they claim to be.
    Unreadable,
}

/// One picture sent inside a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// Its attachment index ([`crate::Attachment::index`]).
    pub index: u32,
    /// A safe file name: the sender's, cleaned, or `picture-N.ext`.
    pub filename: String,
    /// What it is, by its bytes.
    pub kind: PictureKind,
    /// Decoded size in bytes.
    pub size: u64,
    /// Width from the picture's header, when it could be read.
    pub width: Option<u32>,
    /// Height from the picture's header, when it could be read.
    pub height: Option<u32>,
    /// The sender's description (`alt` text), cleaned; untrusted text.
    pub description: Option<String>,
    /// Whether it is shown, held back, too large, or not a picture.
    pub state: PictureState,
}

/// What Always Load From This Sender can do for a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SenderTrust {
    /// The sender's address, only when verified ([`verified_sender`]).
    pub address: Option<String>,
    /// The person's own receiving server verified the sender.
    pub verified: bool,
    /// The sender can be added (verified, not in Junk, not added yet).
    pub can_always_load: bool,
    /// Remote images of this message load by themselves (verified sender
    /// added, not in Junk).
    pub always_load: bool,
    /// The sender's row, when added ([`TrustedSender::id`]).
    pub trusted_id: Option<i64>,
}

/// The pictures of one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureList {
    /// The message.
    pub message_id: MessageId,
    /// In message order, at most [`MAX_PICTURES`].
    pub pictures: Vec<Picture>,
    /// The message is in Junk: its pictures are held back.
    pub in_junk: bool,
    /// What Always Load From This Sender can do.
    pub sender: SenderTrust,
}

/// One picture's bytes, as it came.
///
/// **`data` is the sender's.** It is served only with `content_type` (from
/// its bytes, one of four raster types) or as `application/octet-stream`,
/// always as a download.
#[derive(Clone, PartialEq, Eq)]
pub struct PictureContent {
    /// Its attachment index.
    pub index: u32,
    /// A safe file name ([`Picture::filename`]).
    pub filename: String,
    /// From the bytes; `None` for anything but PNG, JPEG, GIF or WebP.
    pub content_type: Option<&'static str>,
    /// The bytes, transfer-decoded.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for PictureContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PictureContent")
            .field("index", &self.index)
            .field("content_type", &self.content_type)
            .field("len", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// Save All on the web: a ZIP of every picture of a message.
#[derive(Clone, PartialEq, Eq)]
pub struct PicturesArchive {
    /// `pictures.zip`.
    pub filename: String,
    /// The ZIP.
    pub data: Vec<u8>,
    /// How many pictures it holds.
    pub entries: u32,
}

impl std::fmt::Debug for PicturesArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PicturesArchive")
            .field("entries", &self.entries)
            .field("len", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// A sender whose remote images are always loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSender {
    /// Its id, for removing it.
    pub id: i64,
    /// The account it was added for.
    pub account_id: AccountId,
    /// The exact address, as it was shown.
    pub address: String,
    /// Unix time it was added.
    pub added_at: i64,
}

/// How a message's frame is asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameOptions {
    /// With the pictures of the owner's kept Load Images.
    pub with_images: bool,
    /// Show Large Pictures.
    pub large: bool,
    /// Show Pictures Sent Inside (Junk).
    pub inside: bool,
}

/// The state and size of one listed picture: `raster` when its bytes are a
/// PNG, JPEG, GIF or WebP; `data` its bytes when they were decoded;
/// `not_picture` for an SVG or a declared non-picture; `fitting` the state
/// of a readable picture within the pixel limits (shown, large or too
/// large for the display).
fn picture_state(
    raster: bool,
    data: Option<&[u8]>,
    not_picture: bool,
    fitting: PictureState,
) -> (PictureState, Option<u32>, Option<u32>) {
    if !raster {
        let state = if not_picture {
            PictureState::NotPicture
        } else if data.is_none() {
            PictureState::TooLarge
        } else {
            PictureState::Unreadable
        };
        return (state, None, None);
    }
    match data.map_or(Inspected::Unreadable, inspect) {
        Inspected::Fits(w, h) => (fitting, Some(w), Some(h)),
        Inspected::TooBig(w, h) => (PictureState::TooBig, Some(w), Some(h)),
        Inspected::Unreadable => (PictureState::Unreadable, None, None),
    }
}

/// Lists the pictures of the complete message `raw`, with the display's
/// limits (`each` and `total` bytes) deciding which are shown, and the
/// message's HTML read for descriptions while it is at most `max_html`
/// bytes.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed.
pub(crate) fn list_pictures(
    raw: &[u8],
    each: usize,
    total_limit: usize,
    max_html: usize,
) -> Result<Vec<Picture>> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let descriptions = message
        .html_body()
        .find(|p| matches!(p.kind(), PartKind::Html))
        .filter(|p| p.decoded_len() <= max_html)
        .and_then(|p| p.text().map(|t| descriptions(&t)))
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut listed = HashSet::new();
    let mut inline_seen = HashSet::new();
    let mut large_seen = HashSet::new();
    let (mut total, mut large_total) = (0usize, 0usize);
    for (index, part) in message
        .attachments()
        .enumerate()
        .filter(|(_, p)| p.content_id().is_some())
        .take(MAX_INLINE_PARTS)
    {
        let Some(id) = part.content_id().and_then(clean_message_id) else {
            continue;
        };
        let key = id.to_ascii_lowercase();
        let declared = content_type_of(&part);
        let size = part.decoded_len();
        // Never decoded past what Show Large Pictures could show.
        let data = (size <= LARGE_PICTURE_BYTES).then(|| part.decoded());
        let data = data.as_deref().filter(|d| d.len() <= LARGE_PICTURE_BYTES);
        let raster = data.and_then(raster_type);
        // The display's own choice (`prepare_html`), in normal and large mode.
        let fits = |seen: &mut HashSet<String>, sum: &mut usize, each: usize, all: usize| {
            let ok = raster.is_some()
                && size <= each
                && sum.saturating_add(size) <= all
                && data.is_some_and(|d| d.len() <= each)
                && seen.insert(key.clone());
            if ok {
                *sum = sum.saturating_add(data.map_or(0, <[u8]>::len));
            }
            ok
        };
        let shown = fits(&mut inline_seen, &mut total, each, total_limit);
        let large = fits(
            &mut large_seen,
            &mut large_total,
            LARGE_PICTURE_BYTES.max(each),
            LARGE_PICTURES_TOTAL.max(total_limit),
        );
        let declared_kind = declared_kind(&declared);
        let kind = match raster.and_then(PictureKind::of_raster) {
            Some(kind) => kind,
            None if declared == "image/svg+xml" || data.is_some_and(looks_like_svg) => {
                PictureKind::Svg
            }
            None => match declared_kind {
                Some(kind) => kind,
                None => continue,
            },
        };
        if !listed.insert(key.clone()) {
            continue;
        }
        let not_picture = kind == PictureKind::Svg || declared_kind == Some(PictureKind::Other);
        let fitting = if shown {
            PictureState::Shown
        } else if large {
            PictureState::Large
        } else {
            PictureState::TooLarge
        };
        let (state, width, height) = picture_state(raster.is_some(), data, not_picture, fitting);
        let number = out.len() + 1;
        let filename = match part.attachment_name().filter(|n| !n.trim().is_empty()) {
            Some(name) => safe_filename(Some(name)),
            None => format!("picture-{number}.{}", kind.extension()),
        };
        out.push(Picture {
            index: u32::try_from(index).unwrap_or(u32::MAX),
            filename,
            kind,
            size: u64::try_from(size).unwrap_or(u64::MAX),
            width,
            height,
            description: descriptions.get(&key).cloned(),
            state,
        });
    }
    Ok(out)
}

/// The kind a declared `image/` type names (`None`: not an image type).
fn declared_kind(declared: &str) -> Option<PictureKind> {
    let sub = declared.strip_prefix("image/")?;
    Some(match sub {
        "png" => PictureKind::Png,
        "jpeg" | "jpg" | "pjpeg" => PictureKind::Jpeg,
        "gif" => PictureKind::Gif,
        "webp" => PictureKind::Webp,
        "svg+xml" => PictureKind::Svg,
        _ => PictureKind::Other,
    })
}

/// Whether the first bytes of `data` look like SVG (never opened: only so
/// that it is called SVG in the list).
fn looks_like_svg(data: &[u8]) -> bool {
    let head = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    text.contains("<svg")
}

/// The bytes of the pictures at `indexes` of the complete message `raw`, from
/// one parse, each at most `each` bytes and all at most `total` together.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed;
/// [`Error::AttachmentTooLarge`] past a limit (checked before decoding, and
/// again on the decoded bytes).
pub(crate) fn picture_bytes(
    raw: &[u8],
    indexes: &[u32],
    each: usize,
    total: usize,
) -> Result<Vec<Vec<u8>>> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let parts: Vec<_> = message.attachments().collect();
    let too_large = |size: usize, limit: usize| Error::AttachmentTooLarge {
        size: u64::try_from(size).unwrap_or(u64::MAX),
        limit: u64::try_from(limit).unwrap_or(u64::MAX),
    };
    let mut out = Vec::with_capacity(indexes.len());
    let mut sum = 0usize;
    for &index in indexes {
        let part = usize::try_from(index)
            .ok()
            .and_then(|i| parts.get(i))
            .ok_or(Error::NotFound {
                what: "picture",
                id: i64::from(index),
            })?;
        let size = part.decoded_len();
        if size > each {
            return Err(too_large(size, each));
        }
        if sum.saturating_add(size) > total {
            return Err(too_large(sum.saturating_add(size), total));
        }
        let data = part.decoded().into_owned();
        if data.len() > each {
            return Err(too_large(data.len(), each));
        }
        sum = sum.saturating_add(data.len());
        if sum > total {
            return Err(too_large(sum, total));
        }
        out.push(data);
    }
    Ok(out)
}

// ------------------------------------------------------------- descriptions

/// The `alt` text of every `<img src="cid:…">` of `html`, by Content-ID in
/// lower case (the first one wins).
fn descriptions(html: &str) -> HashMap<String, String> {
    struct Sink {
        found: RefCell<HashMap<String, String>>,
    }
    impl TokenSink for Sink {
        type Handle = ();
        fn process_token(&self, token: HtmlToken, _line: u64) -> TokenSinkResult<()> {
            if let HtmlToken::TagToken(tag) = token {
                if tag.kind == TagKind::StartTag && &*tag.name == "img" {
                    let attr = |name: &str| {
                        tag.attrs
                            .iter()
                            .find(|a| &*a.name.local == name)
                            .map(|a| a.value.to_string())
                    };
                    if let (Some(src), Some(alt)) = (attr("src"), attr("alt")) {
                        if let (Some(id), Some(alt)) =
                            (content_id_of(&src), clean_description(&alt))
                        {
                            let mut found = self.found.borrow_mut();
                            if found.len() < MAX_DESCRIBED {
                                found.entry(id.to_ascii_lowercase()).or_insert(alt);
                            }
                        }
                    }
                }
            }
            TokenSinkResult::Continue
        }
    }
    let sink = Sink {
        found: RefCell::new(HashMap::new()),
    };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    tokenizer.sink.found.take()
}

/// A description as shown: control characters made spaces, invisible ones
/// dropped, whitespace runs made one space, at most
/// [`MAX_DESCRIPTION_CHARS`] (cut with `…`); `None` when nothing is left.
pub(crate) fn clean_description(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    let mut space = false;
    for c in raw.chars() {
        if is_invisible(c) {
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        if count >= MAX_DESCRIPTION_CHARS {
            out.push('…');
            break;
        }
        out.push(c);
        count += 1;
    }
    (!out.is_empty()).then_some(out)
}

// ----------------------------------------------------------- verified sender

/// The `From` address of the complete message `raw` when the person's own
/// receiving server (the account's mail host `imap_host`) verified it (see
/// the module docs); `None` otherwise, and whenever anything is unclear.
pub(crate) fn verified_sender(raw: &[u8], imap_host: &str) -> Option<String> {
    let header = header_block(raw);
    let address = single_from(header)?;
    let domain = domain_of(&address)?;
    // The topmost: the one the last server (the person's own) added.
    let results = header_values(header, "authentication-results")
        .into_iter()
        .next()?;
    verified_by(&results, imap_host, &domain).then_some(address)
}

/// Exactly one `From` field with exactly one mailbox: its address, trimmed.
fn single_from(header: &[u8]) -> Option<String> {
    if header_values(header, "from").len() != 1 {
        return None;
    }
    let message = MessageParser::new().parse_headers(header)?;
    let from = message.from()?;
    let mut boxes = from.mailboxes();
    let first = boxes.next()?;
    if boxes.next().is_some() {
        return None;
    }
    let address = first.address()?.trim();
    let ok = !address.is_empty()
        && address.len() <= 320
        && address.matches('@').count() == 1
        && !address
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_invisible(c));
    ok.then(|| address.to_owned())
}

/// The domain of `address`, lower case, without a trailing dot; `None`
/// unless it has a dot and only letters, digits, `-` and `.`.
fn domain_of(address: &str) -> Option<String> {
    let (_, domain) = address.rsplit_once('@')?;
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    let ok = domain.contains('.')
        && !domain.starts_with('.')
        && !domain.contains("..")
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    ok.then_some(domain)
}

/// Whether the `Authentication-Results` value `value` (RFC 8601) was added by
/// `imap_host` and verifies `domain`.
pub(crate) fn verified_by(value: &str, imap_host: &str, domain: &str) -> bool {
    let Some(value) = without_comments(value) else {
        return false;
    };
    let mut parts = split_outside_quotes(&value, ';').into_iter();
    let Some(server) = parts.next() else {
        return false;
    };
    let Some(authserv) = server.split_whitespace().next() else {
        return false;
    };
    let host = crate::dav::host_key(imap_host);
    if host.is_empty() || crate::dav::host_key(authserv) != host {
        return false;
    }
    let mut verified = false;
    for result in parts {
        let words = split_words(&result);
        let Some((method, outcome)) = words.first().and_then(|w| w.split_once('=')) else {
            continue;
        };
        let method = method
            .split('/')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let outcome = outcome.trim().to_ascii_lowercase();
        let property = |name: &str| {
            words.iter().skip(1).find_map(|w| {
                let (key, v) = w.split_once('=')?;
                key.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| unquote(v.trim()).trim_end_matches('.').to_ascii_lowercase())
            })
        };
        match (method.as_str(), outcome.as_str()) {
            ("dmarc", "pass") if property("header.from").is_some_and(|d| d == domain) => {
                verified = true;
            }
            // Any failed DMARC check says the From domain is not the sender's.
            ("dmarc", "fail") => return false,
            ("dkim", "pass") if property("header.d").is_some_and(|d| aligned(&d, domain)) => {
                verified = true;
            }
            _ => {}
        }
    }
    verified
}

/// Relaxed alignment: the signing domain is the From domain or a parent of
/// it (never a bare top-level name).
fn aligned(signing: &str, domain: &str) -> bool {
    signing.contains('.')
        && (signing == domain
            || domain
                .strip_suffix(signing)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// `value` without RFC 5322 comments (nested, with quoted pairs); `None` for
/// unbalanced ones or too deep a nesting.
fn without_comments(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut depth = 0u32;
    let mut quoted = false;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted || depth > 0 => {
                let next = chars.next()?;
                if depth == 0 {
                    out.push(c);
                    out.push(next);
                }
            }
            '"' if depth == 0 => {
                quoted = !quoted;
                out.push(c);
            }
            '(' if !quoted => {
                depth += 1;
                if depth > 16 {
                    return None;
                }
            }
            ')' if !quoted => {
                depth = depth.checked_sub(1)?;
                out.push(' ');
            }
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    (depth == 0 && !quoted).then_some(out)
}

/// `value` split at `sep` outside quoted strings.
fn split_outside_quotes(value: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => {
                current.push(c);
                escaped = true;
            }
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            c if c == sep && !quoted => out.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    out.push(current);
    out
}

/// The words of one result (`method=result` and its `ptype.property=value`
/// pairs), with whitespace around `=` joined.
fn split_words(result: &str) -> Vec<String> {
    let compact = result
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" = ", "=")
        .replace(" =", "=")
        .replace("= ", "=");
    split_outside_quotes(&compact, ' ')
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect()
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

// ---------------------------------------------------------------------- ZIP

/// Unique, safe entry names for `names` (in order): each through
/// [`safe_filename`] (no path separators, control characters or reserved
/// Windows names), then ` (2)`, ` (3)`… before the extension for a name
/// already taken (ignoring case).
pub fn unique_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut taken = HashSet::new();
    let mut out = Vec::new();
    for name in names {
        let safe = safe_filename(Some(name));
        let (stem, ext) = match safe.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
            _ => (safe.clone(), String::new()),
        };
        let mut candidate = safe.clone();
        let mut n = 2u32;
        while !taken.insert(candidate.to_lowercase()) {
            candidate = safe_filename(Some(&format!("{stem} ({n}){ext}")));
            n += 1;
        }
        out.push(candidate);
    }
    out
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    let mut value = 0u32;
    while i < 256 {
        let mut c = value;
        value += 1;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 (IEEE), as ZIP uses it.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = CRC_TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

/// A ZIP archive that stores `entries` (name, bytes) without compression.
/// Names are made unique and safe ([`unique_names`]).
///
/// # Errors
///
/// [`Error::AttachmentTooLarge`] for more than [`MAX_PICTURES`] entries or
/// more than [`MAX_ARCHIVE_BYTES`] of data.
pub fn store_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let data_len: usize = entries.iter().map(|(_, d)| d.len()).sum();
    if entries.len() > MAX_PICTURES || data_len > MAX_ARCHIVE_BYTES {
        return Err(Error::AttachmentTooLarge {
            size: data_len as u64,
            limit: MAX_ARCHIVE_BYTES as u64,
        });
    }
    let names = unique_names(entries.iter().map(|(n, _)| n.as_str()));
    let too_large = || Error::Internal("archive too large".into());
    let u32_of = |n: usize| u32::try_from(n).map_err(|_| too_large());
    let u16_of = |n: usize| u16::try_from(n).map_err(|_| too_large());
    // 1980-01-01 00:00: the archive carries no times.
    let (time, date) = (0u16, 0x21u16);
    let mut out = Vec::with_capacity(data_len + entries.len() * 128 + 22);
    let mut central = Vec::new();
    for ((_, data), name) in entries.iter().zip(&names) {
        let offset = u32_of(out.len())?;
        let crc = crc32(data);
        let size = u32_of(data.len())?;
        let name_len = u16_of(name.len())?;
        // Local file header: version 2.0, UTF-8 names, stored.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&time.to_le_bytes());
        out.extend_from_slice(&date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        // Central directory entry.
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&time.to_le_bytes());
        central.extend_from_slice(&date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&[0u8; 12]); // extra, comment, disk, attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_at = u32_of(out.len())?;
    let central_len = u32_of(central.len())?;
    let count = u16_of(entries.len())?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_len.to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
#[path = "pictures_tests.rs"]
mod tests;
