//! Save All for a message's attachments in the desktop app
//! (`design/mockups/calendar-export-save-all.html`, view 4, decisions D18 to
//! D23): the counterpart of the server's
//! `GET /mail/messages/{messageId}/attachment-archive`, written as a folder of
//! files instead of a ZIP.
//!
//! - `mail_save_attachments` `{ messageId, again? }`: the window gives **only
//!   the message** (and, for Try Again, which folder: `again` is
//!   `"same_folder"` or `"other_folder"`), never a path, a name or an index.
//!   Rust lists the attachments the reading pane lists
//!   ([`wemailit_core::save_all::listed`]), asks for a folder once with the
//!   native folder dialog ([`FolderDialog::choose_for_attachments`]), and
//!   writes each attachment **into that folder only** with [`write_new_file`]
//!   (a temporary `.part` file renamed into place; never replacing a file:
//!   `name (2).pdf`; marked as coming from the internet), one at a time. Names
//!   are the engine's unique safe names ([`wemailit_core::save_all::zip_names`],
//!   the ZIP's names), checked once more for Windows.
//! - One file's failure (larger than 40 MiB, could not be read, took too long)
//!   does not stop the others; a failure of the folder itself (full, gone, not
//!   allowed) stops at once. The answer lists every file: saved (and under
//!   which name), not saved and why, or not tried. What was not saved is
//!   remembered for this message, folder included, so Try Again
//!   (`again: "same_folder"`) saves only those into the same folder without
//!   asking again; `"other_folder"` asks for another folder first.
//! - `mail_save_attachments_progress` `{ messageId }`: the list while it runs
//!   (for the progress bar), or `running: false`.
//! - `mail_save_attachments_stop` `{ messageId }`: Stop. The file being written
//!   is finished (or removed), then nothing more is written; what is saved
//!   stays.
//!
//! One Save All counts as one save (60 a minute) and holds one of the two
//! save slots while it runs; at most 100 files, each at most the attachment
//! limit (40 MiB); no total limit, since files are written one at a time
//! (D23). No new warning for program files, as for one attachment (D21). Logs
//! carry the command name and an error code only, never a name or a path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::save_all::{listed, zip_names, MAX_ARCHIVE_FILES};
use wemailit_core::{ErrorCode as MailCode, MessageId};

use super::attachments::{save_name, write_time, WriteError};
use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{id, parse, to_json, MailHost};
use super::pictures::write_new_file;
use super::wire::MessageArgs;

/// The Save All commands (attachment commands, see
/// [`super::attachments::ATTACHMENT_COMMANDS`]).
pub const SAVE_ALL_COMMANDS: &[&str] = &[
    "mail_save_attachments",
    "mail_save_attachments_progress",
    "mail_save_attachments_stop",
];

/// Which folder Try Again saves into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Again {
    /// The folder of the last Save All of this message, without asking.
    SameFolder,
    /// Ask for another folder first.
    OtherFolder,
}

/// `{ messageId, again? }`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveAllArgs {
    /// Message id.
    pub message_id: i64,
    /// Try Again for the files not saved last time.
    #[serde(default)]
    pub again: Option<Again>,
}

/// Where one file stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// Not tried (yet, or after Stop or a folder failure).
    Waiting,
    /// Being written now.
    Saving,
    /// In the folder.
    Saved,
    /// Not saved.
    Failed,
}

/// Why a file was saved under another name, or not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileNote {
    /// Saved under another name: its name was already in the folder.
    AlreadyThere,
    /// Saved under a numbered name: another attachment has the same name.
    SameName,
    /// Larger than WeMailIt saves (the attachment limit).
    TooLarge,
    /// It could not be read from the message.
    Unreadable,
    /// Saving it took too long.
    TimedOut,
    /// The folder could not be written to.
    Folder,
}

/// One file of a Save All.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    /// The attachment's index (the reading pane's chip).
    pub index: u32,
    /// The name it is saved under unless taken (safe, unique in the message).
    pub name: String,
    /// The name it was saved under, when saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_as: Option<String>,
    /// When another attachment of the message has the same name: that name
    /// (made safe), which `name` numbers (`photo.jpg` for `photo (2).jpg`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_name_as: Option<String>,
    /// Size in bytes, as listed.
    pub size: u64,
    /// Where it stands.
    pub state: FileState,
    /// Why another name, or why not saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<FileNote>,
}

/// How a Save All ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveAllStatus {
    /// Every file was tried (see each one's state).
    Done,
    /// The person closed the folder dialog: nothing was written.
    Cancelled,
    /// Stopped: the files not tried are `waiting`.
    Stopped,
    /// The folder could not be written to: stopped at once.
    FolderFailed,
}

/// The answer of `mail_save_attachments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAllAttachmentsView {
    /// How it ended.
    pub status: SaveAllStatus,
    /// The chosen folder's own name (not its whole path).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Every listed attachment, in message order.
    pub files: Vec<FileView>,
    /// For Try Again: how many files this run tried again.
    pub retried: u32,
}

/// The answer of `mail_save_attachments_progress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressView {
    /// A Save All of this message is running.
    pub running: bool,
    /// The chosen folder's own name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Every file and where it stands.
    pub files: Vec<FileView>,
}

/// The answer of `mail_save_attachments_stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopView {
    /// A Save All of this message was running and will stop.
    pub stopping: bool,
}

/// A Save All that runs.
#[derive(Debug)]
struct Running {
    folder: String,
    files: Vec<FileView>,
    stop: Arc<AtomicBool>,
}

/// What was not saved last time, for Try Again.
#[derive(Debug)]
struct Pending {
    message: i64,
    folder: PathBuf,
    files: Vec<FileView>,
}

/// The Save All state the host keeps: the runs (for progress and Stop) and
/// the last unfinished one (for Try Again).
#[derive(Debug, Default)]
pub struct SaveAllState {
    running: HashMap<i64, Running>,
    pending: Option<Pending>,
}

/// Removes a run from the state when it ends, however it ends.
struct RunGuard {
    host: MailHost,
    message: i64,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.host.save_all_state().running.remove(&self.message);
    }
}

/// Runs Save All command `name` (the callers checked the size of `args`).
///
/// # Errors
///
/// The command's error.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_save_attachments" => to_json(save_attachments(host, parse(args)?).await),
        "mail_save_attachments_progress" => to_json(progress(host, &parse(args)?)),
        "mail_save_attachments_stop" => to_json(stop(host, &parse(args)?)),
        _ => Err(CommandError::not_found()),
    }
}

/// `413`: more files than one Save All takes.
fn too_many() -> CommandError {
    CommandError::new(
        413,
        ErrorCode::MessageTooLarge,
        "This message has more than 100 attachments. Save them one at a time.",
    )
}

/// `409`: Try Again with nothing waiting to be saved again.
fn nothing_to_try() -> CommandError {
    CommandError::new(
        409,
        ErrorCode::Conflict,
        "Nothing is waiting to be saved again. Press Save All.",
    )
}

/// `429`: this message's Save All runs already.
fn already_running() -> CommandError {
    CommandError::mail_busy("These attachments are being saved already.")
}

/// One of each error this module builds itself (the contract tests check them
/// against `ApiError`).
#[cfg(test)]
pub fn example_errors() -> Vec<CommandError> {
    vec![too_many(), nothing_to_try(), already_running()]
}

fn progress(host: &MailHost, args: &MessageArgs) -> Result<ProgressView, CommandError> {
    host.check_unlocked()?;
    let message = id(args.message_id)?;
    let state = host.save_all_state();
    Ok(match state.running.get(&message) {
        Some(run) => ProgressView {
            running: true,
            folder: Some(run.folder.clone()),
            files: run.files.clone(),
        },
        None => ProgressView {
            running: false,
            folder: None,
            files: Vec::new(),
        },
    })
}

fn stop(host: &MailHost, args: &MessageArgs) -> Result<StopView, CommandError> {
    host.check_unlocked()?;
    let message = id(args.message_id)?;
    let state = host.save_all_state();
    let stopping = state.running.get(&message).is_some_and(|run| {
        run.stop.store(true, Ordering::SeqCst);
        true
    });
    Ok(StopView { stopping })
}

/// The folder's own name, for the window (never the whole path).
fn shown_folder(folder: &Path) -> String {
    folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned())
}

/// The listed attachments of `message` as waiting files, with their unique
/// safe names.
async fn listed_files(host: &MailHost, message: MessageId) -> Result<Vec<FileView>, CommandError> {
    let policy = host.policy();
    let body =
        match tokio::time::timeout(policy.download_fetch_time, host.mail()?.fetch_body(message))
            .await
        {
            Ok(Ok(body)) => body,
            Ok(Err(e)) if e.code == MailCode::TooLarge => {
                return Err(CommandError::new(
                    413,
                    ErrorCode::MessageTooLarge,
                    "This message is larger than WeMailIt downloads.",
                ))
            }
            Ok(Err(e)) => return Err(mail_error(&e)),
            Err(_) => {
                return Err(CommandError::new(
                    504,
                    ErrorCode::MailServerTimeout,
                    "The mail server did not answer in time.",
                ))
            }
        };
    let attachments: Vec<_> = body.attachments.into_iter().filter(listed).collect();
    if attachments.is_empty() {
        return Err(CommandError::not_found());
    }
    if attachments.len() > MAX_ARCHIVE_FILES {
        return Err(too_many());
    }
    let names = zip_names(
        attachments
            .iter()
            .map(|a| a.filename.as_deref().unwrap_or("")),
    );
    Ok(attachments
        .into_iter()
        .zip(names)
        .map(|(a, name)| {
            let own = save_name(a.filename.as_deref());
            FileView {
                index: a.index,
                same_name_as: (own != name).then_some(own),
                name,
                saved_as: None,
                size: a.size,
                state: FileState::Waiting,
                note: None,
            }
        })
        .collect())
}

async fn save_attachments(
    host: &MailHost,
    args: SaveAllArgs,
) -> Result<SaveAllAttachmentsView, CommandError> {
    let message = MessageId(id(args.message_id)?);
    // Counted first (one save), so probing ids costs from the same budget.
    host.hit_download()?;
    // The owner-scoped lookup first, as on the server.
    host.mail()?
        .message(message)
        .await
        .map_err(|e| mail_error(&e))?;
    if host.save_all_state().running.contains_key(&message.0) {
        return Err(already_running());
    }
    let slot = host.download_slot()?;
    let (folder, mut files, retry) = match start(host, message, args.again).await? {
        Start::Go {
            folder,
            files,
            retry,
        } => (folder, files, retry),
        Start::Cancelled(files) => {
            return Ok(SaveAllAttachmentsView {
                status: SaveAllStatus::Cancelled,
                folder: None,
                files,
                retried: 0,
            })
        }
    };
    // Only the files not saved yet are tried (all of them the first time).
    let todo: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.state != FileState::Saved)
        .map(|(i, _)| i)
        .collect();
    for &i in &todo {
        files[i].state = FileState::Waiting;
        files[i].note = None;
        files[i].saved_as = None;
    }
    let shown = shown_folder(&folder);
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut state = host.save_all_state();
        if state.running.contains_key(&message.0) {
            return Err(already_running());
        }
        state.running.insert(
            message.0,
            Running {
                folder: shown.clone(),
                files: files.clone(),
                stop: stop.clone(),
            },
        );
    }
    let _run = RunGuard {
        host: host.clone(),
        message: message.0,
    };
    // Closing the window waits for the file being written.
    let _guard = host.in_flight().start();
    let _slot = slot;
    let (status, tried) = run_files(
        &mut files,
        &todo,
        &stop,
        |files| publish(host, message.0, files),
        |file| {
            let folder = folder.clone();
            async move { save_one(host, message, &folder, &file).await }
        },
    )
    .await;
    if status == SaveAllStatus::FolderFailed {
        tracing::warn!(
            command = "mail_save_attachments",
            code = "folder",
            tried,
            "the folder could not be written to"
        );
    }
    let retried = if retry { tried } else { 0 };
    // What was not saved is kept for Try Again (the newest only).
    {
        let mut state = host.save_all_state();
        state.pending = files
            .iter()
            .any(|f| f.state != FileState::Saved)
            .then(|| Pending {
                message: message.0,
                folder: folder.clone(),
                files: files.clone(),
            });
    }
    Ok(SaveAllAttachmentsView {
        status,
        folder: Some(shown),
        files,
        retried,
    })
}

/// How a Save All begins: the folder and the files, or the folder dialog was
/// closed (nothing saved, not an error).
enum Start {
    Go {
        folder: PathBuf,
        files: Vec<FileView>,
        retry: bool,
    },
    Cancelled(Vec<FileView>),
}

/// The first time: the message's listed attachments and a folder the person
/// chooses. Try Again: the files the last run of this message did not save
/// (kept here, never sent by the page), into the same folder or a new one.
/// A closed dialog or a failure keeps them for another try.
async fn start(
    host: &MailHost,
    message: MessageId,
    again: Option<Again>,
) -> Result<Start, CommandError> {
    let Some(again) = again else {
        let files = listed_files(host, message).await?;
        return Ok(match choose_folder(host, files.len()).await? {
            Some(folder) => Start::Go {
                folder,
                files,
                retry: false,
            },
            None => Start::Cancelled(files),
        });
    };
    let pending = {
        let mut state = host.save_all_state();
        match state.pending.take() {
            Some(p) if p.message == message.0 => p,
            other => {
                state.pending = other;
                return Err(nothing_to_try());
            }
        }
    };
    let chosen = match again {
        Again::SameFolder => Ok(Some(pending.folder.clone())),
        Again::OtherFolder => choose_folder(host, pending.files.len()).await,
    };
    if let Ok(Some(folder)) = chosen {
        return Ok(Start::Go {
            folder,
            files: pending.files,
            retry: true,
        });
    }
    let files = pending.files.clone();
    host.save_all_state().pending = Some(pending);
    chosen.map(|_| Start::Cancelled(files))
}

/// Saves the files of `todo` (indexes into `files`) one at a time with
/// `save`, in order, updating `files` and telling `publish` after each step.
/// One file's failure does not stop the rest; a folder failure stops at once;
/// `stop` stops before the next file. Returns how it ended and how many files
/// were tried.
async fn run_files<F, Fut>(
    files: &mut [FileView],
    todo: &[usize],
    stop: &AtomicBool,
    mut publish: impl FnMut(&[FileView]),
    mut save: F,
) -> (SaveAllStatus, u32)
where
    F: FnMut(FileView) -> Fut,
    Fut: std::future::Future<Output = Result<String, FileNote>>,
{
    let mut tried = 0u32;
    for &i in todo {
        if stop.load(Ordering::SeqCst) {
            return (SaveAllStatus::Stopped, tried);
        }
        files[i].state = FileState::Saving;
        publish(files);
        tried = tried.saturating_add(1);
        match save(files[i].clone()).await {
            Ok(saved_as) => {
                files[i].note = if saved_as != files[i].name {
                    Some(FileNote::AlreadyThere)
                } else if files[i].same_name_as.is_some() {
                    Some(FileNote::SameName)
                } else {
                    None
                };
                files[i].state = FileState::Saved;
                files[i].saved_as = Some(saved_as);
            }
            Err(note) => {
                files[i].state = FileState::Failed;
                files[i].note = Some(note);
                if note == FileNote::Folder {
                    publish(files);
                    return (SaveAllStatus::FolderFailed, tried);
                }
            }
        }
        publish(files);
    }
    (SaveAllStatus::Done, tried)
}

fn publish(host: &MailHost, message: i64, files: &[FileView]) {
    if let Some(run) = host.save_all_state().running.get_mut(&message) {
        run.files = files.to_vec();
    }
}

/// Asks for the folder (the native dialog in the app). `None`: cancelled.
async fn choose_folder(host: &MailHost, count: usize) -> Result<Option<PathBuf>, CommandError> {
    let dialog = host.folder_dialog()?;
    tokio::task::spawn_blocking(move || dialog.choose_for_attachments(count))
        .await
        .map_err(|_| CommandError::internal())
}

/// Takes one attachment from the engine and writes it into `folder`. Returns
/// the name used, or why it was not saved.
async fn save_one(
    host: &MailHost,
    message: MessageId,
    folder: &Path,
    file: &FileView,
) -> Result<String, FileNote> {
    let max = host
        .engine()
        .map_err(|_| FileNote::Unreadable)?
        .limits()
        .max_attachment_download_size;
    if usize::try_from(file.size).map_or(true, |size| size > max) {
        return Err(FileNote::TooLarge);
    }
    let policy = host.policy();
    let mail = host.mail().map_err(|_| FileNote::Unreadable)?;
    let content = match tokio::time::timeout(
        policy.download_fetch_time,
        mail.fetch_attachment(message, file.index),
    )
    .await
    {
        Ok(Ok(content)) => content,
        Ok(Err(e)) if e.code == MailCode::TooLarge => return Err(FileNote::TooLarge),
        Ok(Err(_)) => return Err(FileNote::Unreadable),
        Err(_) => return Err(FileNote::TimedOut),
    };
    if content.data.len() > max {
        return Err(FileNote::TooLarge);
    }
    let data = content.data;
    let deadline = Instant::now()
        + write_time(
            policy.download_send_time,
            policy.download_min_rate,
            data.len(),
        );
    let folder = folder.to_path_buf();
    let name = file.name.clone();
    let written =
        tokio::task::spawn_blocking(move || write_new_file(&folder, &name, &data, deadline))
            .await
            .map_err(|_| FileNote::Folder)?;
    written.map_err(|e| {
        tracing::debug!(
            command = "mail_save_attachments",
            code = e.code(),
            "an attachment was not saved"
        );
        note_of(e)
    })
}

/// Why a write failed, for the list: the folder for anything about the folder
/// (it would fail every file the same way), else the file's own reason.
pub fn note_of(e: WriteError) -> FileNote {
    match e {
        WriteError::TooLarge => FileNote::TooLarge,
        WriteError::TimedOut => FileNote::TimedOut,
        WriteError::Source => FileNote::Unreadable,
        WriteError::BadTarget | WriteError::Io => FileNote::Folder,
    }
}

#[cfg(test)]
#[path = "save_all_tests.rs"]
mod tests;
