//! Save All for a message's attachments (`design/mockups/calendar-export-save-all.html`,
//! decisions D12 to D23).
//!
//! - **Which files**: the attachments the reading pane lists ([`listed`]): every
//!   attachment except a picture the text shows (`inline`, `image/…`, with a
//!   `Content-ID`), which has its own Save All under Pictures In This Message.
//!   The web client's `listed` in `mail/serverSource.ts` is the same rule.
//! - **Web**: one ZIP made by the server ([`archive_files`] then
//!   [`crate::pictures::store_zip`]): files only **stored** (nothing compressed or
//!   unpacked), no folders, no times, names cleaned by the shared file-name rule
//!   and made unique ignoring case ([`zip_names`]: `photo (2).jpg`; the last
//!   resort is `attachment-N.ext`). At most [`MAX_ARCHIVE_FILES`] files and the
//!   one-attachment download limit together (40 MiB by default), so the server
//!   never holds more for a ZIP than for one large attachment. An attachment
//!   whose decoded bytes do not fit (its listed size was an estimate) is left out
//!   and named by its index ([`ArchiveFiles::left_out`]).
//! - **Desktop**: each listed attachment written as its own file into a folder
//!   chosen once (the app's `mail_save_attachments`), with the same names.

use mail_parser::MessageParser;

use crate::error::{Error, Result};
use crate::mime::attachment_of;
use crate::model::Attachment;
use crate::pictures::unique_names_with;

/// The ZIP's name: fixed, so no sender text reaches the outer file name (D16).
pub const ARCHIVE_FILENAME: &str = "attachments.zip";

/// Most files in one Save All (the ZIP, and the desktop's folder) (D15, D23).
pub const MAX_ARCHIVE_FILES: usize = 100;

/// The stem of the last-resort names in a Save All (`attachment-3.pdf`).
pub const FALLBACK_STEM: &str = "attachment";

/// Whether `attachment` is listed with the message's files: every attachment but
/// a picture the text shows (an inline `image/…` part with a `Content-ID`).
pub fn listed(attachment: &Attachment) -> bool {
    let picture_in_text = attachment.inline
        && attachment.content_type.starts_with("image/")
        && attachment
            .content_id
            .as_deref()
            .is_some_and(|id| !id.is_empty());
    !picture_in_text
}

/// Unique safe names for the files of a Save All, in order (see
/// [`crate::pictures::unique_names`]; the last resort is `attachment-N.ext`).
pub fn zip_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    unique_names_with(names, FALLBACK_STEM)
}

/// Save All on the web: the ZIP of a message's listed attachments.
#[derive(Clone, PartialEq, Eq)]
pub struct AttachmentsArchive {
    /// [`ARCHIVE_FILENAME`].
    pub filename: String,
    /// The ZIP.
    pub data: Vec<u8>,
    /// How many files it holds.
    pub entries: u32,
    /// The attachments (by index) left out because they could not be read.
    pub left_out: Vec<u32>,
}

impl std::fmt::Debug for AttachmentsArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentsArchive")
            .field("entries", &self.entries)
            .field("len", &self.data.len())
            .field("left_out", &self.left_out)
            .finish_non_exhaustive()
    }
}

/// The files of a Save All ZIP: (unique safe name, bytes) in message order, and
/// the attachments left out.
#[derive(Clone, PartialEq, Eq)]
pub struct ArchiveFiles {
    /// Name and bytes of each file.
    pub files: Vec<(String, Vec<u8>)>,
    /// The listed attachments (by index) that are not in `files`.
    pub left_out: Vec<u32>,
}

impl std::fmt::Debug for ArchiveFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiveFiles")
            .field("files", &self.files.len())
            .field("left_out", &self.left_out)
            .finish()
    }
}

/// The listed attachments of the complete message `raw`, decoded, for one ZIP of
/// at most `limit` bytes of files ([`MAX_ARCHIVE_FILES`] files).
///
/// The listed sizes are checked first, before anything is decoded. Then each is
/// decoded in turn and the bytes added up as they come; an attachment that would
/// take the total over `limit` (its listed size was a low estimate) is left out
/// and named in [`ArchiveFiles::left_out`]. Names come from [`zip_names`] over
/// the files kept.
///
/// # Errors
///
/// [`Error::Mime`] for a message that cannot be parsed; [`Error::NotFound`]
/// when it lists no attachment; [`Error::AttachmentTooLarge`] for more than
/// [`MAX_ARCHIVE_FILES`] listed attachments or listed sizes over `limit`
/// together.
pub fn archive_files(raw: &[u8], limit: usize) -> Result<ArchiveFiles> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| Error::Mime("message has no header block or body".into()))?;
    let parts: Vec<_> = message
        .attachments()
        .enumerate()
        .filter(|(index, part)| listed(&attachment_of(*index, part)))
        .collect();
    if parts.is_empty() {
        return Err(Error::NotFound {
            what: "attachments",
            id: 0,
        });
    }
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    if parts.len() > MAX_ARCHIVE_FILES {
        return Err(Error::AttachmentTooLarge {
            size: u64::try_from(parts.len()).unwrap_or(u64::MAX),
            limit: limit_u64,
        });
    }
    let listed_total = parts.iter().fold(0u64, |sum, (_, part)| {
        sum.saturating_add(u64::try_from(part.decoded_len()).unwrap_or(u64::MAX))
    });
    if listed_total > limit_u64 {
        return Err(Error::AttachmentTooLarge {
            size: listed_total,
            limit: limit_u64,
        });
    }
    // Decoded one at a time, as the files are taken.
    let (kept, left_out) = take_within(
        parts.iter().map(|(index, part)| {
            (
                u32::try_from(*index).unwrap_or(u32::MAX),
                part.attachment_name().unwrap_or(""),
                part.decoded(),
            )
        }),
        limit,
    );
    let names = zip_names(kept.iter().map(|(name, _)| *name));
    let files = names
        .into_iter()
        .zip(kept)
        .map(|(name, (_, data))| (name, data))
        .collect();
    Ok(ArchiveFiles { files, left_out })
}

/// The files of `decoded` (index, name, bytes) that fit into `limit` bytes
/// together, in order, and the indexes of those that did not: each is added to
/// the running total as it comes, and one that would take the total over
/// `limit` is left out (later, smaller ones may still fit).
fn take_within<'a>(
    decoded: impl IntoIterator<Item = (u32, &'a str, std::borrow::Cow<'a, [u8]>)>,
    limit: usize,
) -> (Vec<(&'a str, Vec<u8>)>, Vec<u32>) {
    let mut used = 0usize;
    let mut kept = Vec::new();
    let mut left_out = Vec::new();
    for (index, name, data) in decoded {
        match used.checked_add(data.len()) {
            Some(total) if total <= limit => {
                used = total;
                kept.push((name, data.into_owned()));
            }
            _ => left_out.push(index),
        }
    }
    (kept, left_out)
}

#[cfg(test)]
#[path = "save_all_tests.rs"]
mod tests;
