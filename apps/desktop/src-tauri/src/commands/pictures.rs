//! Pictures in mail, the reading half: the desktop's counterparts of the
//! server's `GET /mail/messages/{messageId}/pictures`, `…/pictures/{index}`,
//! `…/picture-archive`, `POST …/trusted-sender`, `GET /mail/trusted-senders`
//! and `DELETE /mail/trusted-senders/{senderId}`
//! (`crates/wemailit-server/src/api/mail_pictures.rs`), with the same wire
//! shapes and texts:
//!
//! - `mail_pictures` `{ messageId }`: the list (`PictureListView`);
//! - `mail_picture_data` `{ messageId, index }`: one picture for the viewer
//!   and the tiles, as `{ contentType, data }` (base64). Only a picture the
//!   list shows as one, with its type from its **bytes** (PNG, JPEG, GIF or
//!   WebP; never SVG), at most 15 MiB; anything else is refused. The page
//!   checks the bytes again before it builds a `data:` URL;
//! - `mail_save_picture` `{ messageId, index }`: the native Save dialog, then
//!   the file is written as `mail_save_attachment` writes one
//!   ([`write_file`]: a temporary file renamed into place, marked as coming
//!   from the internet);
//! - `mail_save_pictures` `{ messageId }`: Save All. The native folder choice
//!   ([`FolderDialog`]), then every picture is written **into that folder
//!   only** ([`write_new_file`]): the engine's unique safe names, checked
//!   once more for Windows; a name already taken in the folder is never
//!   replaced (`name (2).png`, created with "create new" semantics). At most
//!   256 pictures and 40 MiB together (the engine's limit);
//! - `mail_trust_sender` `{ messageId }`, `mail_trusted_senders` `{}`,
//!   `mail_remove_trusted_sender` `{ senderId }`: Always Load From This
//!   Sender, and the list in Settings → Mail. The address always comes from
//!   the message (only for a sender the account's own mail host verified;
//!   never in Junk), never from the window.
//!
//! Every command counts towards the `pictures` window (the server's
//! `mail_pictures`, 300 a minute) before anything is looked at; the saves also
//! count as downloads and take a download slot. The owner-scoped lookup of
//! the message comes first, so an id that is not the local owner's is
//! `not_found`. Logs carry the command name and an error code only, never a
//! file name, a path or an address.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::file_name::MAX_FILENAME_CHARS;
use wemailit_core::pictures::{
    Picture, PictureContent, PictureList, SenderTrust, TrustedSender, LARGE_PICTURE_BYTES,
    MAX_ARCHIVE_BYTES,
};
use wemailit_core::{ErrorCode as MailCode, MessageId};

use super::attachments::{
    is_windows_safe_name, mark_from_internet, save_name, write_file, write_time,
    SaveAttachmentArgs, SaveDialog, SaveResultView, SaveStatus, WriteError, WRITE_CHUNK_BYTES,
};
use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::{MessageArgs, NoArgs};

/// The pictures commands that stand for one server operation each (mail
/// commands, see [`super::mail::MAIL_COMMANDS`]).
pub const PICTURES_COMMANDS: &[&str] = &[
    "mail_pictures",
    "mail_trust_sender",
    "mail_trusted_senders",
    "mail_remove_trusted_sender",
];

/// The pictures commands that hand bytes to the window or write files, like
/// `mail_save_attachment` (see [`super::attachments::ATTACHMENT_COMMANDS`]).
pub const PICTURE_FILE_COMMANDS: &[&str] = &[
    "mail_picture_data",
    "mail_save_picture",
    "mail_save_pictures",
];

/// How many other names Save All tries for one picture whose name is taken
/// in the chosen folder (`name (2).png` … `name (100).png`).
pub const MAX_NAME_TRIES: u32 = 100;

/// Asks the person for a folder (Save All).
pub trait FolderDialog: Send + Sync + fmt::Debug {
    /// Shows the folder choice and waits for the answer: the chosen folder,
    /// or `None` when the person cancelled. Blocks; called on a blocking
    /// thread.
    fn choose(&self) -> Option<PathBuf>;

    /// The folder choice for Save All of `count` attachments
    /// (`mail_save_attachments`); the same as [`Self::choose`] unless a
    /// dialog words it otherwise.
    fn choose_for_attachments(&self, count: usize) -> Option<PathBuf> {
        let _ = count;
        self.choose()
    }
}

/// `{ senderId }`: a sender from `mail_trusted_senders`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SenderArgs {
    /// The sender's id.
    pub sender_id: i64,
}

/// The server's `PictureView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureView {
    /// Its attachment index.
    pub index: u32,
    /// A safe file name.
    pub filename: String,
    /// `png`, `jpeg`, `gif`, `webp`, `svg` or `other`, by its bytes.
    pub kind: &'static str,
    /// The type's short name, e.g. `PNG`.
    pub label: &'static str,
    /// Size in bytes.
    pub size: u64,
    /// Width, when it could be read.
    pub width: Option<u32>,
    /// Height, when it could be read.
    pub height: Option<u32>,
    /// The sender's description, cleaned.
    pub description: Option<String>,
    /// `shown`, `large`, `too_large`, `too_big`, `not_picture` or
    /// `unreadable`.
    pub state: &'static str,
}

impl From<Picture> for PictureView {
    fn from(p: Picture) -> Self {
        use wemailit_core::pictures::{PictureKind as K, PictureState as S};
        Self {
            index: p.index,
            filename: p.filename,
            kind: match p.kind {
                K::Png => "png",
                K::Jpeg => "jpeg",
                K::Gif => "gif",
                K::Webp => "webp",
                K::Svg => "svg",
                K::Other => "other",
            },
            label: p.kind.label(),
            size: p.size,
            width: p.width,
            height: p.height,
            description: p.description,
            state: match p.state {
                S::Shown => "shown",
                S::Large => "large",
                S::TooLarge => "too_large",
                S::TooBig => "too_big",
                S::NotPicture => "not_picture",
                S::Unreadable => "unreadable",
            },
        }
    }
}

/// The server's `SenderTrustView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SenderTrustView {
    /// The exact address (only for a verified sender).
    pub address: Option<String>,
    /// The account's own mail host verified the sender.
    pub verified: bool,
    /// Always Load From This Sender may be offered.
    pub can_always_load: bool,
    /// The sender was added: load the remote images by themselves.
    pub always_load: bool,
    /// The sender's id, for `mail_remove_trusted_sender`.
    pub trusted_id: Option<String>,
}

impl From<SenderTrust> for SenderTrustView {
    fn from(s: SenderTrust) -> Self {
        Self {
            address: s.address,
            verified: s.verified,
            can_always_load: s.can_always_load,
            always_load: s.always_load,
            trusted_id: s.trusted_id.map(|id| id.to_string()),
        }
    }
}

/// The server's `PictureListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureListView {
    /// Message id.
    pub message_id: String,
    /// In message order.
    pub pictures: Vec<PictureView>,
    /// The message is in Junk.
    pub in_junk: bool,
    /// What Always Load From This Sender can do.
    pub sender: SenderTrustView,
}

impl From<PictureList> for PictureListView {
    fn from(l: PictureList) -> Self {
        Self {
            message_id: l.message_id.0.to_string(),
            pictures: l.pictures.into_iter().map(Into::into).collect(),
            in_junk: l.in_junk,
            sender: l.sender.into(),
        }
    }
}

/// The server's `TrustedSenderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSenderView {
    /// For `mail_remove_trusted_sender`.
    pub id: String,
    /// The account it was added for.
    pub account_id: String,
    /// The exact address.
    pub address: String,
    /// Unix time it was added.
    pub added_at: i64,
}

impl From<TrustedSender> for TrustedSenderView {
    fn from(t: TrustedSender) -> Self {
        Self {
            id: t.id.to_string(),
            account_id: t.account_id.0.to_string(),
            address: t.address,
            added_at: t.added_at,
        }
    }
}

/// The server's `TrustedSendersView`.
#[derive(Debug, Clone, Serialize)]
pub struct TrustedSendersView {
    /// Newest first.
    pub senders: Vec<TrustedSenderView>,
}

/// One picture for the window to show.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureDataView {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`, by the bytes.
    pub content_type: &'static str,
    /// The bytes, base64.
    pub data: String,
}

impl fmt::Debug for PictureDataView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PictureDataView")
            .field("content_type", &self.content_type)
            .field("data_len", &self.data.len())
            .finish()
    }
}

/// How Save All ended (a failure is an error instead).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAllView {
    /// `saved` or `cancelled`.
    pub status: SaveStatus,
    /// The chosen folder's own name (not its whole path), when saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// How many pictures were written.
    pub saved: u32,
}

/// Runs pictures command `name` (of [`PICTURES_COMMANDS`] or
/// [`PICTURE_FILE_COMMANDS`]; the callers checked the size of `args`).
///
/// # Errors
///
/// The command's error.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_pictures" => to_json(pictures(host, parse(args)?).await),
        "mail_picture_data" => to_json(picture_data(host, parse(args)?).await),
        "mail_save_picture" => to_json(save_picture(host, parse(args)?).await),
        "mail_save_pictures" => to_json(save_pictures(host, parse(args)?).await),
        "mail_trust_sender" => to_json(trust_sender(host, parse(args)?).await),
        "mail_trusted_senders" => to_json(trusted_senders(host, parse(args)?).await),
        "mail_remove_trusted_sender" => to_json(remove_trusted_sender(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

fn too_large() -> CommandError {
    CommandError::new(
        413,
        ErrorCode::MessageTooLarge,
        "These pictures are larger than WeMailIt saves at once.",
    )
}

fn not_viewable() -> CommandError {
    CommandError::new(
        422,
        ErrorCode::MailActionRefused,
        "This picture cannot be shown. Save it to open it with another app.",
    )
}

fn not_saved() -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        "The pictures could not all be saved there. Choose another folder and try again.",
    )
}

/// One of each error the pictures commands build themselves (the contract
/// tests check them against `ApiError`).
#[cfg(test)]
pub fn example_errors() -> Vec<CommandError> {
    vec![
        too_large(),
        not_viewable(),
        not_saved(),
        partly_saved(3, 5, "Pictures"),
        refused("Images are never loaded in Junk."),
        refused("not verified"),
    ]
}

/// `409 conflict`: Always Load From This Sender refused (`message` is the
/// engine's own text: exactly [`REFUSED_IN_JUNK`] in Junk).
fn refused(message: &str) -> CommandError {
    use wemailit_core::pictures::REFUSED_IN_JUNK;
    CommandError::new(
        409,
        ErrorCode::Conflict,
        if message == REFUSED_IN_JUNK {
            REFUSED_IN_JUNK
        } else {
            "WeMailIt cannot confirm who sent this message, so images cannot always be loaded \
             from this sender."
        },
    )
}

fn picture_error(e: &wemailit_core::MailError) -> CommandError {
    if e.code == MailCode::TooLarge {
        too_large()
    } else {
        mail_error(e)
    }
}

/// The owner-scoped lookup of a message (`not_found` for anyone else's).
async fn lookup(host: &MailHost, message: i64) -> Result<MessageId, CommandError> {
    let message = MessageId(id(message)?);
    host.mail()?
        .message(message)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(message)
}

fn index_of(index: i64) -> Result<u32, CommandError> {
    u32::try_from(index).map_err(|_| CommandError::not_found())
}

async fn pictures(host: &MailHost, args: MessageArgs) -> Result<PictureListView, CommandError> {
    host.hit_pictures()?;
    let message = lookup(host, args.message_id).await?;
    host.mail()?
        .message_pictures(message)
        .await
        .map(Into::into)
        .map_err(|e| picture_error(&e))
}

async fn fetch(host: &MailHost, args: &SaveAttachmentArgs) -> Result<PictureContent, CommandError> {
    let message = lookup(host, args.message_id).await?;
    let index = index_of(args.index)?;
    let policy = host.policy();
    match tokio::time::timeout(
        policy.download_fetch_time,
        host.mail()?.fetch_picture(message, index),
    )
    .await
    {
        Ok(Ok(content)) => Ok(content),
        Ok(Err(e)) => Err(picture_error(&e)),
        Err(_) => Err(CommandError::new(
            504,
            ErrorCode::MailServerTimeout,
            "The mail server did not answer in time.",
        )),
    }
}

async fn picture_data(
    host: &MailHost,
    args: SaveAttachmentArgs,
) -> Result<PictureDataView, CommandError> {
    host.hit_pictures()?;
    let content = fetch(host, &args).await?;
    picture_view(&content)
}

/// The view of one picture to show: only for one of the four raster types
/// (by its bytes, decided by the engine), at most [`LARGE_PICTURE_BYTES`].
fn picture_view(content: &PictureContent) -> Result<PictureDataView, CommandError> {
    let Some(content_type) = content.content_type else {
        return Err(not_viewable());
    };
    if content.data.len() > LARGE_PICTURE_BYTES {
        return Err(too_large());
    }
    Ok(PictureDataView {
        content_type,
        data: base64::engine::general_purpose::STANDARD.encode(&content.data),
    })
}

async fn save_picture(
    host: &MailHost,
    args: SaveAttachmentArgs,
) -> Result<SaveResultView, CommandError> {
    host.hit_pictures()?;
    host.hit_download()?;
    let slot = host.download_slot()?;
    let content = fetch(host, &args).await?;
    let max = host.engine()?.limits().max_attachment_download_size;
    if content.data.len() > max {
        return Err(too_large());
    }
    let name = save_name(Some(&content.filename));
    let dialog: Arc<dyn SaveDialog> = host.save_dialog()?;
    let chosen = tokio::task::spawn_blocking(move || dialog.choose(&name))
        .await
        .map_err(|_| CommandError::internal())?;
    let Some(target) = chosen else {
        return Ok(SaveResultView {
            status: SaveStatus::Cancelled,
        });
    };
    let policy = host.policy();
    let data = content.data;
    let deadline = Instant::now()
        + write_time(
            policy.download_send_time,
            policy.download_min_rate,
            data.len(),
        );
    let guard = host.in_flight().start();
    let written = tokio::task::spawn_blocking(move || {
        let _held = (slot, guard);
        write_file(
            &target,
            data.chunks(WRITE_CHUNK_BYTES).map(Ok::<_, WriteError>),
            max,
            deadline,
        )
    })
    .await
    .map_err(|_| CommandError::internal())?;
    match written {
        Ok(_) => Ok(SaveResultView {
            status: SaveStatus::Saved,
        }),
        Err(err) => {
            tracing::warn!(
                command = "mail_save_picture",
                code = err.code(),
                "writing the picture failed"
            );
            Err(match err {
                WriteError::TooLarge => too_large(),
                WriteError::TimedOut => CommandError::new(
                    504,
                    ErrorCode::MailServerTimeout,
                    "Saving the picture took too long. Try again.",
                ),
                WriteError::Source | WriteError::BadTarget | WriteError::Io | WriteError::Name => {
                    CommandError::new(
                        500,
                        ErrorCode::Internal,
                        "The picture could not be saved there. Choose another folder and try \
                         again.",
                    )
                }
            })
        }
    }
}

async fn save_pictures(host: &MailHost, args: MessageArgs) -> Result<SaveAllView, CommandError> {
    host.hit_pictures()?;
    host.hit_download()?;
    let slot = host.download_slot()?;
    let message = lookup(host, args.message_id).await?;
    let policy = host.policy();
    let files = match tokio::time::timeout(
        policy.download_fetch_time,
        host.mail()?.picture_files(message),
    )
    .await
    {
        Ok(Ok(files)) => files,
        Ok(Err(e)) => return Err(picture_error(&e)),
        Err(_) => {
            return Err(CommandError::new(
                504,
                ErrorCode::MailServerTimeout,
                "The mail server did not answer in time.",
            ))
        }
    };
    let total: usize = files.iter().map(|f| f.data.len()).sum();
    if total > MAX_ARCHIVE_BYTES {
        return Err(too_large());
    }
    let dialog = host.folder_dialog()?;
    let chosen = tokio::task::spawn_blocking(move || dialog.choose())
        .await
        .map_err(|_| CommandError::internal())?;
    let Some(folder) = chosen else {
        return Ok(SaveAllView {
            status: SaveStatus::Cancelled,
            folder: None,
            saved: 0,
        });
    };
    let deadline =
        Instant::now() + write_time(policy.download_send_time, policy.download_min_rate, total);
    let guard = host.in_flight().start();
    let shown = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    let count = files.len();
    let written = tokio::task::spawn_blocking(move || {
        let _held = (slot, guard);
        save_all(&folder, &files, deadline)
    })
    .await
    .map_err(|_| CommandError::internal())?;
    match written {
        Ok(saved) => Ok(SaveAllView {
            status: SaveStatus::Saved,
            folder: Some(shown),
            saved,
        }),
        Err((err, saved)) => {
            tracing::warn!(
                command = "mail_save_pictures",
                code = err.code(),
                saved,
                "writing the pictures failed"
            );
            Err(match err {
                // Some are in the folder already: say how many.
                _ if saved > 0 => partly_saved(saved, count, &shown),
                WriteError::TooLarge => too_large(),
                WriteError::TimedOut => CommandError::new(
                    504,
                    ErrorCode::MailServerTimeout,
                    "Saving the pictures took too long. Try again.",
                ),
                // Pictures stop at the first failure of any kind, as before.
                WriteError::Source | WriteError::BadTarget | WriteError::Io | WriteError::Name => {
                    not_saved()
                }
            })
        }
    }
}

/// Writes every picture of `files` into `folder` ([`write_new_file`]), in
/// order. Returns how many were written; stops at the first failure (the
/// pictures written before it stay, each whole).
///
/// # Errors
///
/// The [`WriteError`] with how many pictures were written before it;
/// [`WriteError::BadTarget`] when `folder` is not an absolute path to an
/// existing folder.
pub fn save_all(
    folder: &Path,
    files: &[PictureContent],
    deadline: Instant,
) -> Result<u32, (WriteError, u32)> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err((WriteError::BadTarget, 0));
    }
    let mut saved = 0u32;
    for file in files {
        write_new_file(folder, &file.filename, &file.data, deadline).map_err(|e| (e, saved))?;
        saved = saved.saturating_add(1);
    }
    Ok(saved)
}

/// `500`: the pictures stopped part-way; says how many are already in the
/// folder (they stay there).
fn partly_saved(saved: u32, total: usize, folder: &str) -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        &format!(
            "{saved} of {total} pictures were saved to {folder}; the others could not be saved \
             there. Choose another folder and try again."
        ),
    )
}

/// Writes `data` as a **new** file in `folder` named `name` (made safe for
/// Windows first, [`save_name`]): into a temporary file in `folder`, then
/// renamed to the name only if no file of that name exists (never replacing
/// one), else to `stem (2).ext`, `stem (3).ext`… up to [`MAX_NAME_TRIES`].
/// The name never holds a path separator, so nothing is written outside
/// `folder`. Returns the name used. A long name is shortened before ` (n)` is
/// added, so that the numbered name still fits [`MAX_FILENAME_CHARS`] and
/// keeps its number and extension.
///
/// # Errors
///
/// See [`WriteError`]: [`WriteError::Io`] when the temporary file could not be
/// created or written (the folder failed); [`WriteError::Name`] when it was
/// written but could not be renamed to any of the names (only this file
/// failed).
pub fn write_new_file(
    folder: &Path,
    name: &str,
    data: &[u8],
    deadline: Instant,
) -> Result<String, WriteError> {
    use std::io::Write as _;
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(WriteError::BadTarget);
    }
    let safe = save_name(Some(name));
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (safe.clone(), String::new()),
    };
    let numbered = |n: u32| {
        let counter = format!(" ({n})");
        let room = MAX_FILENAME_CHARS
            .saturating_sub(ext.chars().count())
            .saturating_sub(counter.chars().count());
        let short: String = stem.chars().take(room).collect();
        let short = short.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
        save_name(Some(&format!("{short}{counter}{ext}")))
    };
    // Removed when dropped: on every early return below.
    let mut part = tempfile::Builder::new()
        .prefix(".wemailit-")
        .suffix(".part")
        .tempfile_in(folder)
        .map_err(|_| WriteError::Io)?;
    for chunk in data.chunks(WRITE_CHUNK_BYTES) {
        if Instant::now() > deadline {
            return Err(WriteError::TimedOut);
        }
        part.write_all(chunk).map_err(|_| WriteError::Io)?;
    }
    part.as_file_mut().sync_all().map_err(|_| WriteError::Io)?;
    mark_from_internet(part.path());
    let mut candidate = safe.clone();
    for n in 2..=MAX_NAME_TRIES + 1 {
        if !is_windows_safe_name(&candidate) {
            candidate = save_name(Some(&candidate));
        }
        let target = folder.join(&candidate);
        // Only a plain name in the chosen folder.
        if target.parent() != Some(folder) {
            return Err(WriteError::BadTarget);
        }
        match part.persist_noclobber(&target) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                part = e.file;
                candidate = numbered(n);
            }
            // The folder took the temporary file, so the folder works: only
            // this name could not be used.
            Err(_) => return Err(WriteError::Name),
        }
    }
    Err(WriteError::Name)
}

async fn trust_sender(
    host: &MailHost,
    args: MessageArgs,
) -> Result<TrustedSenderView, CommandError> {
    host.hit_pictures()?;
    let message = lookup(host, args.message_id).await?;
    match host.mail()?.allow_sender_images(message).await {
        Ok(sender) => Ok(sender.into()),
        Err(e) if e.code == MailCode::Refused => Err(refused(&e.message)),
        Err(e) => Err(picture_error(&e)),
    }
}

async fn trusted_senders(
    host: &MailHost,
    _args: NoArgs,
) -> Result<TrustedSendersView, CommandError> {
    host.hit_pictures()?;
    let senders = host
        .mail()?
        .trusted_senders()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(TrustedSendersView {
        senders: senders.into_iter().map(Into::into).collect(),
    })
}

/// `null` once removed (the server's `204`).
async fn remove_trusted_sender(host: &MailHost, args: SenderArgs) -> Result<Value, CommandError> {
    host.hit_pictures()?;
    let sender = id(args.sender_id)?;
    match host.mail()?.remove_trusted_sender(sender).await {
        Ok(()) => Ok(Value::Null),
        Err(e) if e.code == MailCode::NotFound => Err(CommandError::not_found()),
        Err(e) => Err(mail_error(&e)),
    }
}

/// The native folder choice, over the app's main window.
pub struct NativeFolderDialog<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> NativeFolderDialog<R> {
    /// The dialog for `app`'s main window.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> fmt::Debug for NativeFolderDialog<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeFolderDialog")
    }
}

impl<R: tauri::Runtime> FolderDialog for NativeFolderDialog<R> {
    fn choose(&self) -> Option<PathBuf> {
        use tauri::Manager as _;
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save All Pictures")
            .set_can_create_directories(true);
        if let Ok(folder) = self
            .app
            .path()
            .picture_dir()
            .or_else(|_| self.app.path().download_dir())
        {
            dialog = dialog.set_directory(folder);
        }
        if let Some(window) = self.app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.pick_folder()
    }

    fn choose_for_attachments(&self, count: usize) -> Option<PathBuf> {
        use tauri::Manager as _;
        let mut dialog = rfd::FileDialog::new()
            .set_title(format!("Choose A Folder For {count} Attachments"))
            .set_can_create_directories(true);
        if let Ok(folder) = self.app.path().download_dir() {
            dialog = dialog.set_directory(folder);
        }
        if let Some(window) = self.app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.pick_folder()
    }
}

#[cfg(test)]
#[path = "pictures_tests.rs"]
mod tests;
