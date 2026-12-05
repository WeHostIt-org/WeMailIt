//! Pictures in mail, the reading half: the pictures sent inside a message
//! (its parts with a `Content-ID`), what is known of each from its own bytes,
//! the senders whose remote images a person chose to always load, and the
//! ZIP of Save All.
//!
//! - **What is listed.** The parts of the message with a `Content-ID` whose
//!   bytes are the picture type the part declares (PNG, JPEG, GIF, WebP:
//!   [`claimed_raster`]), in message order, at most [`MAX_PICTURES`]. Any
//!   other part (SVG, another type, bytes that are not what the part claims,
//!   or too large to check) is no picture: it stays an ordinary attachment,
//!   and the display does not show it either. So is a picture the HTML never
//!   places with `<img src="cid:…">` (several mail programs give ordinary
//!   attachments a Content-ID). A `Content-ID` named twice is listed once. A
//!   file name keeps the sender's name, made safe, with the extension of the
//!   type the bytes have.
//! - **Shown or not.** Worked out as the display does: the parts it is given
//!   ([`crate::mime::prepare_html`], in message order within the limits),
//!   then its walk over the HTML's images in document order, where each use
//!   of a picture, every `data:` picture and the pixel total
//!   ([`MAX_MESSAGE_PIXELS`]) count again. A picture the walk reaches is
//!   shown; one it reaches only with [`LARGE_PICTURE_BYTES`] each and
//!   [`LARGE_PICTURES_TOTAL`] together is "not shown yet" (Show Large
//!   Pictures shows it); the rest are too large. Only remote pictures that
//!   Load Images fetched are not known to the list.
//!   A picture whose header declares more than the size limits of
//!   [`crate::html_image`] is too big to show, one whose header cannot be
//!   read is unreadable. None of this decodes a picture.
//! - **Descriptions** are the `alt` text the message's HTML gives the
//!   picture's `cid:` image, cleaned of control and invisible characters and
//!   cut at [`MAX_DESCRIPTION_CHARS`].
//! - **Always load from a sender** ([`verified_sender`]) is offered only
//!   on a Mailcow account ([`crate::AccountConfig::mailcow`]), outside Junk,
//!   Sent and Drafts, for a sender the person's own receiving server
//!   verified: exactly one `Authentication-Results` header names the
//!   account's mail host as its `authserv-id`, it is the topmost (the one the
//!   last server added), and read strictly ([`verified_by`]) it holds exactly
//!   one DMARC result, `pass`, for the `From` domain. DKIM alone never
//!   verifies. A message with no or several `From` addresses is never
//!   verified.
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
use crate::file_name::{is_invisible, safe_filename, MAX_EXTENSION_CHARS, MAX_FILENAME_CHARS};
use crate::html::image::{inspect, pixels as image_pixels, Inspected, MAX_MESSAGE_PIXELS};
use crate::html::{
    claimed_raster, content_id_of, decode_data_url, raster_type, MAX_IMAGE_SOURCES,
    MAX_INLINE_PARTS,
};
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

/// The refusal of anything that would load images in Junk (Always Load From
/// This Sender, Load Images). Hosts tell it from other refusals by this exact
/// text.
pub const REFUSED_IN_JUNK: &str = "Images are never loaded in Junk.";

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
    /// Whether the call that answered with it added it (false when it was
    /// there already, and for every sender read back): only an addition is
    /// recorded in the audit log.
    pub added_now: bool,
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

/// Lists the pictures of the complete message `raw` that its HTML places
/// (`<img src="cid:…">`), with the display's limits (`each` and `total`
/// bytes) deciding which are shown exactly as the display walks the HTML:
/// each use of a picture, every `data:` picture and the pixel total count.
/// The HTML is read while it is at most `max_html` bytes (a larger one is
/// not shown, so nothing is listed). Remote pictures Load Images fetched are
/// not known here: they can still keep a later picture out of the frame.
///
/// The module docs ("What is listed", "Shown or not") have the rules.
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
    let (large_each, large_all) = (
        LARGE_PICTURE_BYTES.max(each),
        LARGE_PICTURES_TOTAL.max(total_limit),
    );
    let html = message
        .html_body()
        .find(|p| matches!(p.kind(), PartKind::Html))
        .filter(|p| p.decoded_len() <= max_html)
        .and_then(|p| p.text().map(|t| html_images(&t, large_each)))
        .unwrap_or_default();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut listed = HashSet::new();
    let mut inline_seen = HashSet::new();
    let mut large_seen = HashSet::new();
    let (mut total, mut large_total) = (0usize, 0usize);
    // The pictures the display is given (`prepare_html`) in normal and large
    // mode: Content-ID to (bytes, pixels), for those it can embed at all.
    let mut offered: HashMap<String, (usize, u64)> = HashMap::new();
    let mut offered_large: HashMap<String, (usize, u64)> = HashMap::new();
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
        // Never decoded past what Show Large Pictures could show (a larger
        // part cannot be checked, so it is no picture here).
        let data = (size <= LARGE_PICTURE_BYTES).then(|| part.decoded());
        let data = data.as_deref().filter(|d| d.len() <= LARGE_PICTURE_BYTES);
        // Only bytes that are the raster type the part claims: the display
        // applies the same rule (`prepare_html`).
        let raster = data.and_then(|d| claimed_raster(&declared, d));
        // What the display embeds of it (the sanitiser's `judge`).
        let pixels = raster.and(data).and_then(image_pixels);
        // The display's own choice (`prepare_html`), in normal and large
        // mode: every part with a Content-ID counts, placed in the HTML or not.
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
        let len = data.map_or(0, <[u8]>::len);
        if fits(&mut inline_seen, &mut total, each, total_limit) {
            if let Some(p) = pixels {
                offered.insert(key.clone(), (len, p));
            }
        }
        if fits(&mut large_seen, &mut large_total, large_each, large_all) {
            if let Some(p) = pixels {
                offered_large.insert(key.clone(), (len, p));
            }
        }
        // Anything else (SVG, another type, bytes that are not what the part
        // claims) is no picture: it stays an ordinary attachment. So is a
        // picture the HTML never places (several mail programs give every
        // attachment a Content-ID): the display would never show it.
        let (Some(kind), Some(data)) = (raster.and_then(PictureKind::of_raster), data) else {
            continue;
        };
        if !html.places(&key) || !listed.insert(key.clone()) {
            continue;
        }
        candidates.push(Candidate {
            index,
            key,
            kind,
            size,
            inspected: inspect(data),
            filename: part
                .attachment_name()
                .filter(|n| !n.trim().is_empty())
                .map(str::to_owned),
        });
    }
    // Each use of a picture, the `data:` pictures and the pixel total count
    // in the display as it walks the HTML; a picture it never reaches in
    // normal mode is "not shown yet" when large mode reaches it.
    let shown = embedded(&html.refs, &offered, each, total_limit);
    let shown_large = embedded(&html.refs, &offered_large, large_each, large_all);
    Ok(candidates
        .into_iter()
        .enumerate()
        .map(|(n, c)| c.into_picture(n + 1, &shown, &shown_large, &html.descriptions))
        .collect())
}

/// One listed picture of [`list_pictures`], before the display's walk over
/// the HTML decides whether it is shown.
struct Candidate {
    index: usize,
    key: String,
    kind: PictureKind,
    size: usize,
    inspected: Inspected,
    filename: Option<String>,
}

impl Candidate {
    /// The listed picture `number` (from 1), shown when the display's walk
    /// in normal mode reaches it (`shown`), not shown yet when only the
    /// large mode does (`shown_large`).
    fn into_picture(
        self,
        number: usize,
        shown: &HashSet<String>,
        shown_large: &HashSet<String>,
        descriptions: &HashMap<String, String>,
    ) -> Picture {
        let fitting = if shown.contains(&self.key) {
            PictureState::Shown
        } else if shown_large.contains(&self.key) {
            PictureState::Large
        } else {
            PictureState::TooLarge
        };
        let (state, width, height) = match self.inspected {
            Inspected::Fits(w, h) => (fitting, Some(w), Some(h)),
            Inspected::TooBig(w, h) => (PictureState::TooBig, Some(w), Some(h)),
            Inspected::Unreadable => (PictureState::Unreadable, None, None),
        };
        // The sender's name, made safe, with the extension of the type the
        // bytes have (never the sender's).
        let filename = match self.filename {
            Some(name) => with_extension(&safe_filename(Some(&name)), self.kind),
            None => format!("picture-{number}.{}", self.kind.extension()),
        };
        Picture {
            index: u32::try_from(self.index).unwrap_or(u32::MAX),
            filename,
            kind: self.kind,
            size: u64::try_from(self.size).unwrap_or(u64::MAX),
            width,
            height,
            description: descriptions.get(&self.key).cloned(),
            state,
        }
    }
}

/// `name` split before its extension: (`stem`, `.ext`), or (`name`, an empty
/// string) when it has none, or one longer than a file name keeps.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.chars().count() <= MAX_EXTENSION_CHARS =>
        {
            name.split_at(stem.len())
        }
        _ => (name, ""),
    }
}

/// The safe name `safe` with the extension of `kind` (kept when it already is
/// one of that type's, in any case; replaced otherwise).
fn with_extension(safe: &str, kind: PictureKind) -> String {
    let (stem, dotted) = split_extension(safe);
    let ext = dotted.trim_start_matches('.');
    let kept = ext.eq_ignore_ascii_case(kind.extension())
        || (kind == PictureKind::Jpeg
            && ["jpeg", "jpe"].iter().any(|e| ext.eq_ignore_ascii_case(e)));
    if kept {
        safe.to_owned()
    } else {
        safe_filename(Some(&format!("{stem}.{}", kind.extension())))
    }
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

/// One `<img src>` of a message's HTML, in document order, as the display
/// counts it ([`crate::html`]'s `image_source`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ImageRef {
    /// `cid:`, the Content-ID in lower case.
    Cid(String),
    /// A `data:` picture: its decoded bytes and pixels (`None` when the
    /// display would never show it: not a raster type, an unreadable header,
    /// or more than `max_data` bytes).
    Data(Option<(usize, u64)>),
    /// Anything else (a remote picture: not loaded when the list is made).
    Other,
}

/// What the list needs of a message's HTML: the `alt` text of every
/// `<img src="cid:…">` by Content-ID in lower case (the first one wins), and
/// every image source in document order (at most
/// [`crate::html::MAX_IMAGE_SOURCES`], as the display).
#[derive(Debug, Default)]
struct HtmlImages {
    descriptions: HashMap<String, String>,
    refs: Vec<ImageRef>,
}

impl HtmlImages {
    /// Whether the HTML places the Content-ID `key` (lower case) anywhere.
    fn places(&self, key: &str) -> bool {
        self.refs
            .iter()
            .any(|r| matches!(r, ImageRef::Cid(id) if id == key))
    }
}

/// Reads `html` for [`HtmlImages`]; a `data:` picture is decoded when it is
/// at most `max_data` bytes (the larger of the two display modes' limits).
fn html_images(html: &str, max_data: usize) -> HtmlImages {
    struct Sink {
        found: RefCell<HtmlImages>,
        max_data: usize,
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
                    let Some(src) = attr("src") else {
                        return TokenSinkResult::Continue;
                    };
                    let mut found = self.found.borrow_mut();
                    if found.refs.len() < MAX_IMAGE_SOURCES {
                        let image = image_ref(&src, self.max_data);
                        found.refs.push(image);
                    }
                    if let (Some(id), Some(alt)) = (
                        content_id_of(&src),
                        attr("alt").as_deref().and_then(clean_description),
                    ) {
                        if found.descriptions.len() < MAX_DESCRIBED {
                            found
                                .descriptions
                                .entry(id.to_ascii_lowercase())
                                .or_insert(alt);
                        }
                    }
                }
            }
            TokenSinkResult::Continue
        }
    }
    let sink = Sink {
        found: RefCell::new(HtmlImages::default()),
        max_data,
    };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from(html));
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    tokenizer.sink.found.take()
}

/// One image source as the display reads it (`image_source`).
fn image_ref(src: &str, max_data: usize) -> ImageRef {
    let scheme = url::Url::parse(src).ok().map(|u| u.scheme().to_owned());
    match scheme.as_deref() {
        Some("cid") => {
            content_id_of(src).map_or(ImageRef::Other, |id| ImageRef::Cid(id.to_ascii_lowercase()))
        }
        Some("data") => ImageRef::Data(decode_data_url(src, max_data).and_then(|data| {
            raster_type(&data)?;
            Some((data.len(), image_pixels(&data)?))
        })),
        _ => ImageRef::Other,
    }
}

/// The Content-IDs (lower case) the display embeds at least once, walking
/// `refs` as it does: each use of a picture counts again against `total`
/// bytes and [`MAX_MESSAGE_PIXELS`], as do `data:` pictures of at most
/// `each` bytes; `offered` are the pictures it was given (bytes, pixels).
fn embedded(
    refs: &[ImageRef],
    offered: &HashMap<String, (usize, u64)>,
    each: usize,
    total: usize,
) -> HashSet<String> {
    let (mut bytes, mut pixels) = (0usize, 0u64);
    let mut out = HashSet::new();
    let mut fits = |b: usize, p: u64| {
        let (Some(nb), Some(np)) = (bytes.checked_add(b), pixels.checked_add(p)) else {
            return false;
        };
        if nb > total || np > MAX_MESSAGE_PIXELS {
            return false;
        }
        bytes = nb;
        pixels = np;
        true
    };
    for image in refs {
        match image {
            ImageRef::Cid(id) => {
                if let Some(&(b, p)) = offered.get(id) {
                    if fits(b, p) {
                        out.insert(id.clone());
                    }
                }
            }
            ImageRef::Data(Some((b, p))) if *b <= each => {
                fits(*b, *p);
            }
            ImageRef::Data(_) | ImageRef::Other => {}
        }
    }
    out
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
///
/// Exactly one `Authentication-Results` header may name `imap_host` as its
/// `authserv-id`, and it must be the topmost (the one the last server, the
/// person's own, added): a second one, above or below, was written by
/// someone else, and then nothing is trusted. A header whose `authserv-id`
/// cannot be read refuses too (it could be hiding one). The caller decides
/// whether the account and folder may be verified at all (a Mailcow account,
/// not Junk, Sent or Drafts).
pub(crate) fn verified_sender(raw: &[u8], imap_host: &str) -> Option<String> {
    let host = crate::dav::host_key(imap_host);
    if host.is_empty() {
        return None;
    }
    let header = header_block(raw);
    let address = single_from(header)?;
    let domain = domain_of(&address)?;
    let results = header_values(header, "authentication-results");
    let mut naming = Vec::new();
    for (position, value) in results.iter().enumerate() {
        if crate::dav::host_key(&authserv_id(value)?) == host {
            naming.push(position);
        }
    }
    if naming != [0] {
        return None;
    }
    verified_by(results.first()?, imap_host, &domain).then_some(address)
}

/// The `authserv-id` of an `Authentication-Results` value: its first word,
/// comments removed (nested ones allowed here, as other servers write them).
/// `None` when it cannot be read.
fn authserv_id(value: &str) -> Option<String> {
    let value = without_comments(value)?;
    let first = split_outside_quotes(&value, ';').into_iter().next()?;
    let id = first.split_whitespace().next()?;
    (!id.is_empty()).then(|| id.to_owned())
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
///
/// Read strictly, because a receiving server copies sender-chosen text into
/// it (the envelope sender, the HELO name, DKIM values), sometimes inside
/// comments: anything that does not parse exactly means "not verified".
/// - No control characters but tab, no backslash anywhere, no nested comment
///   and no quote inside a comment ([`strict_without_comments`]).
/// - `authserv-id [version]`, then results: `none`, or `method[/version]=result`
///   followed only by `reason=value` and `ptype.property=value` words
///   (`ptype` one of `smtp`, `header`, `body`, `policy`), no property twice.
/// - Exactly one `dmarc` result, `pass`, with exactly one `header.from` equal
///   to `domain`. DKIM results are not used: a signature says nothing about
///   the `From` domain unless DMARC says so.
pub(crate) fn verified_by(value: &str, imap_host: &str, domain: &str) -> bool {
    if value.chars().any(|c| c.is_control() && c != '\t') || value.contains('\\') {
        return false;
    }
    let Some(value) = strict_without_comments(value) else {
        return false;
    };
    let mut parts = split_outside_quotes(&value, ';').into_iter();
    let Some(server) = parts.next() else {
        return false;
    };
    let (authserv, version) = {
        let mut words = server.split_whitespace();
        (words.next(), (words.next(), words.next()))
    };
    let Some(authserv) = authserv else {
        return false;
    };
    match version {
        (None, None) => {}
        (Some(v), None) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {}
        _ => return false,
    }
    let host = crate::dav::host_key(imap_host);
    if host.is_empty() || crate::dav::host_key(authserv) != host {
        return false;
    }
    let mut dmarc: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for result in parts {
        let words = split_words(&result);
        let Some(first) = words.first() else {
            return false;
        };
        if words.len() == 1 && first.eq_ignore_ascii_case("none") {
            continue;
        }
        let Some((method, outcome)) = first.split_once('=') else {
            return false;
        };
        let (method, method_version) = match method.split_once('/') {
            Some((m, v)) => (m, Some(v)),
            None => (method, None),
        };
        let word = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        if !word(method)
            || !word(outcome)
            || method_version
                .is_some_and(|v| v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        let mut properties: Vec<(String, String)> = Vec::new();
        for w in &words[1..] {
            let Some((key, v)) = w.split_once('=') else {
                return false;
            };
            let key = key.to_ascii_lowercase();
            let known = key == "reason"
                || key.split_once('.').is_some_and(|(ptype, property)| {
                    matches!(ptype, "smtp" | "header" | "body" | "policy")
                        && !property.is_empty()
                        && property
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                });
            if !known || v.is_empty() || properties.iter().any(|(k, _)| *k == key) {
                return false;
            }
            properties.push((key, v.to_owned()));
        }
        if method.eq_ignore_ascii_case("dmarc") {
            dmarc.push((outcome.to_ascii_lowercase(), properties));
        }
    }
    let [(outcome, properties)] = dmarc.as_slice() else {
        return false;
    };
    outcome == "pass"
        && properties.iter().any(|(k, v)| {
            k == "header.from" && unquote(v).trim_end_matches('.').to_ascii_lowercase() == domain
        })
}

/// `value` without RFC 5322 comments, strictly: a comment may not nest and
/// may hold no quote (a quote there is sender text the server did not
/// escape, which could end the comment early); `None` for those and for
/// unbalanced comments or quotes.
fn strict_without_comments(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut in_comment = false;
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' if in_comment => return None,
            '"' => {
                quoted = !quoted;
                out.push(c);
            }
            '(' | ')' if quoted => out.push(c),
            '(' if in_comment => return None,
            '(' => in_comment = true,
            ')' if in_comment => {
                in_comment = false;
                out.push(' ');
            }
            ')' => return None,
            _ if in_comment => {}
            _ => out.push(c),
        }
    }
    (!in_comment && !quoted).then_some(out)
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

/// Most ` (n)` counters tried for one name before [`unique_names`] falls back
/// to `picture-N.ext`.
const MAX_NAME_TRIES: u32 = 1000;

/// Unique, safe entry names for `names` (in order): each through
/// [`safe_filename`] (no path separators, control characters or reserved
/// Windows names), then ` (2)`, ` (3)`… before the extension for a name
/// already taken (ignoring case). The stem is cut first so that the counter
/// and the extension always fit [`MAX_FILENAME_CHARS`] (cutting the counter
/// off would give the same name again). After [`MAX_NAME_TRIES`] counters, the
/// name is `picture-N.ext` (`N` its position), then `picture-N-2.ext`,
/// `picture-N-3.ext`… if even that is taken: every step gives a name not tried before, so this always
/// ends, within the number of names already taken.
pub fn unique_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    unique_names_with(names, "picture")
}

/// [`unique_names`] with `fallback` instead of `picture` in the last-resort
/// names (`attachment-N.ext` for Save All of attachments). `fallback` must be
/// a plain safe name stem (letters, digits and `-`).
pub fn unique_names_with<'a>(
    names: impl IntoIterator<Item = &'a str>,
    fallback: &str,
) -> Vec<String> {
    let mut taken = HashSet::new();
    // The next counter to try for each name, so that many copies of one name
    // do not try every earlier counter again (which would take quadratic time).
    let mut next_counter: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for (position, name) in names.into_iter().enumerate() {
        let safe = safe_filename(Some(name));
        let key = safe.to_lowercase();
        let (stem, ext) = split_extension(&safe);
        let with_counter = |counter: &str| {
            let room = MAX_FILENAME_CHARS
                .saturating_sub(ext.chars().count())
                .saturating_sub(counter.chars().count());
            let short: String = stem.chars().take(room).collect();
            let short = short.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
            safe_filename(Some(&format!("{short}{counter}{ext}")))
        };
        let mut candidate = safe.clone();
        let mut n = next_counter.get(&key).copied().unwrap_or(2);
        while !taken.insert(candidate.to_lowercase()) {
            candidate = if n <= MAX_NAME_TRIES {
                with_counter(&format!(" ({n})"))
            } else {
                let k = n - MAX_NAME_TRIES;
                let suffix = if k == 1 {
                    String::new()
                } else {
                    format!("-{k}")
                };
                safe_filename(Some(&format!("{fallback}-{}{suffix}{ext}", position + 1)))
            };
            n = n.saturating_add(1);
        }
        next_counter.insert(key, n);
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
    // The exact size, reserved once (no growth, which would double the
    // buffer): per entry a 30-byte local header, the name and the data, then a
    // 46-byte central directory entry and the name again; a 22-byte end record.
    let all_names: usize = names.iter().map(String::len).sum();
    let central_size = entries.len() * ZIP_CENTRAL_HEADER + all_names;
    let total = data_len + entries.len() * ZIP_LOCAL_HEADER + all_names + central_size + ZIP_END;
    let mut out = Vec::with_capacity(total);
    let mut central = Vec::with_capacity(central_size);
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
    debug_assert_eq!(out.len(), total);
    Ok(out)
}

/// Bytes of a ZIP local file header before the name.
const ZIP_LOCAL_HEADER: usize = 30;
/// Bytes of a ZIP central directory entry before the name.
const ZIP_CENTRAL_HEADER: usize = 46;
/// Bytes of the ZIP end of central directory record.
const ZIP_END: usize = 22;

#[cfg(test)]
#[path = "pictures_tests.rs"]
mod tests;
