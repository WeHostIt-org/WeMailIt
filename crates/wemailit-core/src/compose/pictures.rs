//! Pictures in the text of a message being written (the writing half of
//! Pictures In Mail).
//!
//! - **How they travel.** A picture added in the composer comes once, with
//!   its bytes, in the save (or send) that first carries it
//!   ([`Draft::pictures`](super::Draft::pictures)). The saved copy then holds
//!   it as a part of the message; later saves and the send keep it from there
//!   by its index ([`Draft::kept_pictures`](super::Draft::kept_pictures)), the
//!   way files are kept, so it is not uploaded again on every save.
//! - **How they are sent** (decision 18): the HTML and its pictures form a
//!   `multipart/related` part (RFC 2387); each picture is a part of its own
//!   with `Content-Disposition: inline` and a random `Content-ID` the HTML
//!   names with `cid:`. New pictures name a Content-ID of 32 random hex
//!   digits and `@wemailit`, made by the composer ([`new_content_id_ok`]);
//!   kept ones keep the one their part has.
//! - **What is allowed** (decisions 13 and 14): PNG, JPEG, GIF or WebP by
//!   their bytes, at most [`MAX_PICTURE_BYTES`] each and
//!   [`MAX_PICTURES_IN_TEXT`] in a message (all counted in the message size
//!   limit), with a header that declares at most [`MAX_PICTURE_SIDE`] pixels
//!   a side and [`MAX_PICTURE_PIXELS`] in all. Every picture must be named by
//!   the HTML (`cid:` and its id).
//! - **Location and camera details** (decision 12) are removed from every
//!   picture unless the person chose to keep them for it
//!   ([`OutgoingPicture::keep_details`]): see [`super::picture_details`]. No
//!   picture is decoded or re-encoded here; a picture whose details cannot be
//!   removed is refused ([`PictureProblem::DetailsNotRemoved`]), never sent
//!   with them. The work runs off the async threads.

use serde::{Deserialize, Serialize};

use super::SendFieldError;
use crate::error::{Error, Result};

/// Largest picture in the text (bytes, after any shrinking on the device).
pub const MAX_PICTURE_BYTES: usize = 10 * 1024 * 1024;

/// Most pictures in the text of one message.
pub const MAX_PICTURES_IN_TEXT: usize = 50;

/// Longest side a picture in the text may declare, in pixels.
pub const MAX_PICTURE_SIDE: u32 = 16_384;

/// Most pixels a picture in the text may declare (one frame).
pub const MAX_PICTURE_PIXELS: u64 = 100_000_000;

/// The domain part of a new picture's Content-ID.
pub const CONTENT_ID_DOMAIN: &str = "wemailit";

/// A picture put in the text, new in this request.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingPicture {
    /// Its Content-ID, without angle brackets: for a new picture 32 lowercase
    /// hex digits, `@`, [`CONTENT_ID_DOMAIN`] ([`new_content_id_ok`]). The
    /// HTML shows it with `<img src="cid:…">`.
    pub content_id: String,
    /// File name given to the part (cleaned; `picture.ext` when nothing is
    /// left).
    pub filename: String,
    /// The picture's bytes.
    pub data: Vec<u8>,
    /// Keep its location and camera details (the person unticked their
    /// removal). Default: they are removed.
    #[serde(default)]
    pub keep_details: bool,
}

impl std::fmt::Debug for OutgoingPicture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingPicture")
            .field("content_id", &self.content_id)
            .field("size", &self.data.len())
            .field("keep_details", &self.keep_details)
            .finish_non_exhaustive()
    }
}

/// A picture of the saved copy of the draft to keep in the text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptPicture {
    /// Its [`Attachment::index`](crate::Attachment::index) in the saved copy.
    pub index: u32,
    /// Keep its location and camera details. Default: removed (again; that
    /// changes nothing for a picture they were removed from already).
    #[serde(default)]
    pub keep_details: bool,
}

/// Why a picture in the text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PictureProblem {
    /// Not a PNG, JPEG, GIF or WebP by its bytes (HEIC, TIFF, SVG, BMP …).
    NotPicture,
    /// Over [`MAX_PICTURE_BYTES`].
    TooLarge,
    /// Its header declares more than [`MAX_PICTURE_SIDE`] or
    /// [`MAX_PICTURE_PIXELS`], or cannot be read.
    TooManyPixels,
    /// Its location and camera details could not be removed, or (details
    /// kept) it could not be walked to its end.
    DetailsNotRemoved,
    /// A moving (animated) WebP picture: its size cannot be read without
    /// decoding it, so it is never put in the text (the composer says so too).
    Moving,
    /// The HTML shows a picture of WeMailIt's own (`cid:…@wemailit`) that the
    /// request does not carry: sending or saving it would lose the picture.
    Missing,
    /// The HTML does not show it.
    NotInText,
    /// A new picture's Content-ID is not one the composer makes.
    ContentId,
    /// The same picture (Content-ID, or index of the saved copy) twice.
    Duplicate,
    /// The saved copy has no picture in the text at this index.
    NotFound,
    /// Pictures without an HTML version of the message.
    NoHtml,
    /// More than [`MAX_PICTURES_IN_TEXT`] (the place is the count).
    TooMany,
}

/// Whether `id` is a Content-ID the composer makes for a new picture: 32
/// lowercase hex digits, `@`, [`CONTENT_ID_DOMAIN`].
pub fn new_content_id_ok(id: &str) -> bool {
    id.split_once('@').is_some_and(|(left, right)| {
        right == CONTENT_ID_DOMAIN
            && left.len() == 32
            && left
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Whether a kept picture's Content-ID (another program's, perhaps) can be
/// written in a header: printable ASCII without angle brackets or spaces, at
/// most 250 characters.
pub(crate) fn kept_content_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 250
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'<' && b != b'>' && b != b'"')
}

/// The answer to a refused picture, the same on the server and the desktop
/// app: the field (`pictures[i]`, or `{kept_prefix}[i]` for a kept one,
/// `pictures` for too many) with a code and English text, and whether it is
/// `413 message_too_large` rather than `422 validation_failed`.
/// `kept_prefix` is `keptPictures` for a save and `draft.keptPictures` for a
/// send.
pub fn picture_refusal(
    kept: bool,
    place: usize,
    problem: PictureProblem,
    kept_prefix: &str,
) -> (bool, SendFieldError) {
    let field = match (problem, kept) {
        (PictureProblem::TooMany | PictureProblem::NoHtml | PictureProblem::Missing, _) => {
            "pictures".to_owned()
        }
        (_, true) => format!("{kept_prefix}[{place}]"),
        (_, false) => format!("pictures[{place}]"),
    };
    let (too_large, code, message) = match problem {
        PictureProblem::NotPicture => (
            false,
            "not_allowed",
            "Only PNG, JPEG, GIF and WebP pictures can be put in the text. Attach this one as \
             a file instead."
                .to_owned(),
        ),
        PictureProblem::TooLarge => (
            true,
            "too_large",
            format!(
                "Each picture in the text can be at most {MAX_PICTURE_BYTES} bytes. Make it \
                 smaller, or attach it as a file."
            ),
        ),
        PictureProblem::TooManyPixels => (
            true,
            "too_large",
            format!(
                "This picture is larger than WeMailIt puts in the text (at most \
                 {MAX_PICTURE_SIDE} pixels a side). Make it smaller, or attach it as a file."
            ),
        ),
        PictureProblem::DetailsNotRemoved => (
            false,
            "details_not_removed",
            "The location and camera details of this picture could not be removed, so it was \
             not put in the message. Attach it as a file instead."
                .to_owned(),
        ),
        PictureProblem::Moving => (
            false,
            "not_allowed",
            "Moving WebP pictures cannot be put in the text. Attach this one as a file instead."
                .to_owned(),
        ),
        PictureProblem::Missing => (
            false,
            "not_found",
            "A picture shown in the text was not sent with the message, so nothing was saved \
             or sent. Insert it again, or remove it."
                .to_owned(),
        ),
        PictureProblem::NotInText => (
            false,
            "not_in_text",
            "This picture is not in the text of the message.".to_owned(),
        ),
        PictureProblem::ContentId => (
            false,
            "invalid",
            "This picture's id is not one WeMailIt gives.".to_owned(),
        ),
        PictureProblem::Duplicate => (
            false,
            "duplicate",
            "This picture is listed twice.".to_owned(),
        ),
        PictureProblem::NotFound => (
            false,
            "kept_file_missing",
            "This picture of the saved draft could not be found. Insert it again, or remove \
             it."
            .to_owned(),
        ),
        PictureProblem::NoHtml => (
            false,
            "not_allowed",
            "Pictures in the text need the formatted version of the message.".to_owned(),
        ),
        PictureProblem::TooMany => (
            true,
            "too_many",
            format!("A message can have at most {MAX_PICTURES_IN_TEXT} pictures in the text."),
        ),
    };
    (
        too_large,
        SendFieldError {
            field,
            code,
            message,
        },
    )
}

fn refused(kept: bool, place: usize, problem: PictureProblem) -> Error {
    Error::PictureRefused {
        kept,
        place,
        problem,
    }
}

/// The checks that need no work on the bytes, run with the other draft
/// checks before anything is contacted (and again once kept pictures are
/// taken from the saved copy): the count, each picture's size and a
/// Content-ID that can be written, the same picture twice, and an HTML
/// version. That a new picture's Content-ID is one the composer makes is
/// checked by [`prepare_pictures`], which knows which pictures are new.
pub(crate) fn check_pictures(draft: &super::Draft) -> Result<()> {
    let count = draft
        .pictures
        .len()
        .saturating_add(draft.kept_pictures.len());
    if count > MAX_PICTURES_IN_TEXT {
        return Err(refused(false, count, PictureProblem::TooMany));
    }
    if count > 0 && draft.html.is_none() {
        return Err(refused(false, 0, PictureProblem::NoHtml));
    }
    let mut seen = std::collections::HashSet::new();
    for (place, p) in draft.pictures.iter().enumerate() {
        if !kept_content_id_ok(&p.content_id) {
            return Err(refused(false, place, PictureProblem::ContentId));
        }
        if !seen.insert(p.content_id.as_str()) {
            return Err(refused(false, place, PictureProblem::Duplicate));
        }
        if p.data.len() > MAX_PICTURE_BYTES {
            return Err(refused(false, place, PictureProblem::TooLarge));
        }
    }
    if let Some(place) = super::duplicate_places(
        &draft
            .kept_pictures
            .iter()
            .map(|k| k.index)
            .collect::<Vec<_>>(),
    )
    .first()
    {
        return Err(refused(true, *place, PictureProblem::Duplicate));
    }
    Ok(())
}

/// One picture, checked and cleaned: its type by its bytes, its declared
/// size, its details removed unless kept. `kept` and `place` say which entry
/// of the request it was, for a refusal.
fn prepare_one(
    picture: OutgoingPicture,
    html: &str,
    kept: bool,
    place: usize,
) -> Result<OutgoingPicture> {
    let Some(kind) = crate::html::raster_type(&picture.data) else {
        return Err(refused(kept, place, PictureProblem::NotPicture));
    };
    if picture.data.len() > MAX_PICTURE_BYTES {
        return Err(refused(kept, place, PictureProblem::TooLarge));
    }
    if super::picture_details::moving_webp(&picture.data) {
        return Err(refused(kept, place, PictureProblem::Moving));
    }
    match crate::html::image::declared(&picture.data) {
        Some((w, h))
            if w > 0
                && h > 0
                && w <= MAX_PICTURE_SIDE
                && h <= MAX_PICTURE_SIDE
                && u64::from(w) * u64::from(h) <= MAX_PICTURE_PIXELS => {}
        _ => return Err(refused(kept, place, PictureProblem::TooManyPixels)),
    }
    if !html.contains(&format!("cid:{}", picture.content_id)) {
        return Err(refused(kept, place, PictureProblem::NotInText));
    }
    // Walked either way: with its details kept, a picture is still checked to
    // its end, and nothing after the end of the image goes out.
    let data = if picture.keep_details {
        super::picture_details::keep_details(&picture.data)
    } else {
        super::picture_details::remove_details(&picture.data)
    }
    .ok_or_else(|| refused(kept, place, PictureProblem::DetailsNotRemoved))?;
    let extension = match kind {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let name = crate::file_name::safe_filename(Some(&picture.filename));
    let filename = if name == crate::file_name::FALLBACK_FILENAME {
        format!("picture.{extension}")
    } else {
        name
    };
    Ok(OutgoingPicture {
        content_id: picture.content_id,
        filename,
        data,
        keep_details: picture.keep_details,
    })
}

/// Every picture of the draft, checked and cleaned (see the module docs):
/// the kept ones first, in their order, then the new ones. Runs on the
/// blocking pool: it walks every picture's bytes.
///
/// # Errors
///
/// [`Error::PictureRefused`] for the first picture that is refused.
pub(crate) fn prepare_pictures(
    kept: Vec<OutgoingPicture>,
    new: Vec<OutgoingPicture>,
    html: Option<&str>,
) -> Result<Vec<OutgoingPicture>> {
    if kept.is_empty() && new.is_empty() {
        // The text may still show a picture of WeMailIt's own: never lost.
        if html.is_some_and(|h| !own_pictures_shown(h).is_empty()) {
            return Err(refused(false, 0, PictureProblem::Missing));
        }
        return Ok(Vec::new());
    }
    let Some(html) = html else {
        return Err(refused(false, 0, PictureProblem::NoHtml));
    };
    let mut out = Vec::with_capacity(kept.len() + new.len());
    let mut seen = std::collections::HashSet::new();
    for (is_kept, list) in [(true, kept), (false, new)] {
        for (place, picture) in list.into_iter().enumerate() {
            if !is_kept && !new_content_id_ok(&picture.content_id) {
                return Err(refused(false, place, PictureProblem::ContentId));
            }
            if !seen.insert(picture.content_id.clone()) {
                return Err(refused(is_kept, place, PictureProblem::Duplicate));
            }
            out.push(prepare_one(picture, html, is_kept, place)?);
        }
    }
    if own_pictures_shown(html)
        .iter()
        .any(|id| !seen.contains(id.as_str()))
    {
        return Err(refused(false, 0, PictureProblem::Missing));
    }
    Ok(out)
}

/// The Content-IDs of WeMailIt's own pictures (`cid:` + 32 hex digits +
/// `@wemailit`) the HTML shows. A client that leaves one out of the request
/// would otherwise save or send a message with that picture lost.
pub(crate) fn own_pictures_shown(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("cid:") {
        rest = &rest[at + 4..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '@'))
            .unwrap_or(rest.len());
        let id = &rest[..end];
        if new_content_id_ok(id) && !out.iter().any(|x| x == id) {
            out.push(id.to_owned());
        }
    }
    out
}

/// A picture as a request carries it (server and desktop app alike), before
/// it is checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PictureInput {
    /// Its Content-ID ([`new_content_id_ok`]).
    pub content_id: String,
    /// Its file name.
    pub filename: String,
    /// Its bytes, standard base64 with padding.
    pub content_base64: String,
    /// Keep its location and camera details.
    pub keep_details: bool,
}

/// What [`read_picture_inputs`] found.
#[derive(Debug, Default)]
pub struct PictureInputs {
    /// The decoded pictures (only when nothing was refused).
    pub pictures: Vec<OutgoingPicture>,
    /// `422` problems, by field.
    pub invalid: Vec<SendFieldError>,
    /// `413` problems, by field.
    pub too_large: Vec<SendFieldError>,
}

/// The request checks of pictures in the text, the same on the server and
/// the desktop app, before the engine is asked (it checks them again, and
/// the bytes): at most [`MAX_PICTURES_IN_TEXT`] new and kept ones together,
/// each new one with a Content-ID the composer makes (once), a file name of
/// 1 to 255 characters without control characters, valid base64 and at
/// most [`MAX_PICTURE_BYTES`] (refused from the base64 length before it is
/// decoded); kept ones only with a saved copy, each index once. `kept_prefix`
/// names the kept list's field (`keptPictures`, `draft.keptPictures`).
pub fn read_picture_inputs(
    inputs: Vec<PictureInput>,
    kept: &[KeptPicture],
    kept_prefix: &str,
    has_saved_copy: bool,
) -> PictureInputs {
    use base64::Engine as _;
    let mut out = PictureInputs::default();
    let field = |field: String, code: &'static str, message: &str| SendFieldError {
        field,
        code,
        message: message.to_owned(),
    };
    let count = inputs.len().saturating_add(kept.len());
    if count > MAX_PICTURES_IN_TEXT {
        out.too_large
            .push(picture_refusal(false, count, PictureProblem::TooMany, kept_prefix).1);
        return out;
    }
    if !kept.is_empty() && !has_saved_copy {
        out.invalid.push(field(
            kept_prefix.to_owned(),
            "not_allowed",
            "Pictures can only be kept from a saved copy of the draft.",
        ));
    }
    let indices: Vec<u32> = kept.iter().map(|k| k.index).collect();
    for place in super::duplicate_places(&indices) {
        out.invalid
            .push(picture_refusal(true, place, PictureProblem::Duplicate, kept_prefix).1);
    }
    let mut seen = std::collections::HashSet::new();
    for (i, p) in inputs.into_iter().enumerate() {
        if !new_content_id_ok(&p.content_id) {
            out.invalid.push(field(
                format!("pictures[{i}].contentId"),
                "invalid",
                "Use 32 lowercase hexadecimal characters, then @wemailit.",
            ));
        } else if !seen.insert(p.content_id.clone()) {
            out.invalid
                .push(picture_refusal(false, i, PictureProblem::Duplicate, kept_prefix).1);
        }
        let filename = p.filename.trim();
        if filename.is_empty()
            || filename.chars().count() > 255
            || filename.chars().any(char::is_control)
        {
            out.invalid.push(field(
                format!("pictures[{i}].filename"),
                "invalid",
                "Use a file name of 1 to 255 characters.",
            ));
        }
        if p.content_base64.len() / 4 * 3 > MAX_PICTURE_BYTES.saturating_add(3) {
            out.too_large
                .push(picture_refusal(false, i, PictureProblem::TooLarge, kept_prefix).1);
            continue;
        }
        match base64::engine::general_purpose::STANDARD.decode(p.content_base64.as_bytes()) {
            Ok(data) if data.len() > MAX_PICTURE_BYTES => {
                out.too_large
                    .push(picture_refusal(false, i, PictureProblem::TooLarge, kept_prefix).1);
            }
            Ok(data) => out.pictures.push(OutgoingPicture {
                content_id: p.content_id,
                filename: filename.to_owned(),
                data,
                keep_details: p.keep_details,
            }),
            Err(_) => out.invalid.push(field(
                format!("pictures[{i}].contentBase64"),
                "invalid",
                "The picture is not valid base64.",
            )),
        }
    }
    out
}

/// The answer a host gives to an engine refusal of a picture
/// ([`MailError::picture`](crate::MailError::picture)): `(413 rather than
/// 422, the field)`. `None` when the error is not about a picture.
pub fn picture_answer(err: &crate::MailError, kept_prefix: &str) -> Option<(bool, SendFieldError)> {
    let (kept, place, problem) = err.picture?;
    let place = usize::from(place);
    Some(picture_refusal(kept, place, problem, kept_prefix))
}

/// The total size of the pictures' bytes.
pub(crate) fn pictures_size(pictures: &[OutgoingPicture]) -> usize {
    pictures
        .iter()
        .fold(0usize, |n, p| n.saturating_add(p.data.len()))
}
