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
//! - One file's failure (larger than 40 MiB, could not be read, took too long,
//!   its name could not be used in the folder) does not stop the others; a
//!   failure of the folder itself (the temporary file cannot be made or
//!   written: full, gone, not allowed) stops at once. The answer lists every
//!   file: saved (and under which name), not saved and why, or not tried. The
//!   result is remembered per message (the newest [`MAX_REMEMBERED`]), folder
//!   included, so Try Again (`again: "same_folder"`) saves only the files not
//!   saved into the same folder without asking again; `"other_folder"` asks
//!   for another folder first. Locking the app (which is also what signing
//!   out or blocking a linked app does) forgets every result and stops every
//!   run before its next file; removing an account forgets the results.
//! - `mail_save_attachments_progress` `{ messageId }`: the list while it runs
//!   (for the progress bar; no folder yet while the folder dialog is open),
//!   or `running: false` with the remembered result, so a message shown again
//!   shows its run or how it ended.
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
    /// It was written but could not be given its name (or any numbered name)
    /// in the folder: only this file failed.
    Name,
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
    /// Every saved file is in `folder`. False once Try Again chose another
    /// folder while some files were already saved in the earlier one.
    pub all_in_folder: bool,
}

/// The answer of `mail_save_attachments_progress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressView {
    /// A Save All of this message is running (or its folder dialog is open).
    pub running: bool,
    /// The chosen folder's own name; none while the folder dialog is open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Every file and where it stands.
    pub files: Vec<FileView>,
    /// When none runs: how the last Save All of this message ended, if it is
    /// still remembered (the newest [`MAX_REMEMBERED`] messages, forgotten when
    /// the app locks), so a message shown again shows its result and Try
    /// Again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<SaveAllAttachmentsView>,
}

/// The answer of `mail_save_attachments_stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopView {
    /// A Save All of this message was running and will stop.
    pub stopping: bool,
}

/// How many messages' last Save All results are remembered (for Try Again and
/// for a message shown again); the oldest is forgotten first.
pub const MAX_REMEMBERED: usize = 20;

/// A Save All that runs. Recorded before the folder dialog opens, so a second
/// call for the same message is refused at once and never opens a second
/// dialog.
#[derive(Debug)]
struct Running {
    /// The chosen folder's own name; `None` while the dialog is open.
    folder: Option<String>,
    files: Vec<FileView>,
    stop: Arc<AtomicBool>,
}

/// How the last Save All of a message ended: the answer, and the folder (kept
/// here only, never sent to the window) for Try Again into the same folder.
#[derive(Debug)]
struct Finished {
    folder: PathBuf,
    view: SaveAllAttachmentsView,
    order: u64,
}

/// The Save All state the host keeps: the runs (for progress and Stop) and
/// the last result of each of the newest [`MAX_REMEMBERED`] messages (for Try
/// Again and for a message shown again).
#[derive(Debug, Default)]
pub struct SaveAllState {
    running: HashMap<i64, Running>,
    finished: HashMap<i64, Finished>,
    next_order: u64,
}

impl SaveAllState {
    /// Remembers how `message`'s Save All ended, forgetting the oldest
    /// message's result past [`MAX_REMEMBERED`].
    fn remember(&mut self, message: i64, folder: PathBuf, view: SaveAllAttachmentsView) {
        self.next_order = self.next_order.wrapping_add(1);
        self.finished.insert(
            message,
            Finished {
                folder,
                view,
                order: self.next_order,
            },
        );
        while self.finished.len() > MAX_REMEMBERED {
            let oldest = self
                .finished
                .iter()
                .min_by_key(|(_, f)| f.order)
                .map(|(&m, _)| m);
            match oldest {
                Some(m) => self.finished.remove(&m),
                None => break,
            };
        }
    }

    /// Forgets every remembered result (folder paths and attachment names
    /// included): an account was removed.
    pub fn forget_results(&mut self) {
        self.finished.clear();
    }

    /// The app locked: forgets every remembered result and stops every run
    /// before its next file.
    pub fn lock(&mut self) {
        self.finished.clear();
        for run in self.running.values() {
            run.stop.store(true, Ordering::SeqCst);
        }
    }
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
            folder: run.folder.clone(),
            files: run.files.clone(),
            result: None,
        },
        None => ProgressView {
            running: false,
            folder: None,
            files: Vec::new(),
            result: state.finished.get(&message).map(|f| f.view.clone()),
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
    let stop = Arc::new(AtomicBool::new(false));
    {
        // Recorded before the folder dialog: a second call for this message
        // is refused here and never opens a second dialog or takes a slot.
        let mut state = host.save_all_state();
        if state.running.contains_key(&message.0) {
            return Err(already_running());
        }
        state.running.insert(
            message.0,
            Running {
                folder: None,
                files: Vec::new(),
                stop: stop.clone(),
            },
        );
    }
    let _run = RunGuard {
        host: host.clone(),
        message: message.0,
    };
    let slot = host.download_slot()?;
    let (folder, mut files, retry, all_in_folder) = match start(host, message, args.again).await? {
        Start::Go {
            folder,
            files,
            retry,
            all_in_folder,
        } => (folder, files, retry, all_in_folder),
        Start::Cancelled(files) => {
            return Ok(SaveAllAttachmentsView {
                status: SaveAllStatus::Cancelled,
                folder: None,
                files,
                retried: 0,
                all_in_folder: true,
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
    if let Some(run) = host.save_all_state().running.get_mut(&message.0) {
        run.folder = Some(shown.clone());
        run.files.clone_from(&files);
    }
    // Closing the window waits for the file being written.
    let _guard = host.in_flight().start();
    let _slot = slot;
    let (status, tried) = run_files(
        &mut files,
        &todo,
        // Stop, or the app locked: nothing more is written.
        || stop.load(Ordering::SeqCst) || host.is_locked(),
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
    let view = SaveAllAttachmentsView {
        status,
        folder: Some(shown),
        files,
        retried,
        all_in_folder,
    };
    // Kept for Try Again and for the message shown again (the newest
    // MAX_REMEMBERED messages); never while locked, since locking forgets.
    if !host.is_locked() {
        host.save_all_state()
            .remember(message.0, folder, view.clone());
    }
    Ok(view)
}

/// How a Save All begins: the folder and the files, or the folder dialog was
/// closed (nothing saved, not an error).
enum Start {
    Go {
        folder: PathBuf,
        files: Vec<FileView>,
        retry: bool,
        /// Every file saved so far is in `folder`.
        all_in_folder: bool,
    },
    Cancelled(Vec<FileView>),
}

/// The first time: the message's listed attachments and a folder the person
/// chooses. Try Again: the files the last run of this message did not save
/// (kept here per message, never sent by the page), into the same folder or a
/// new one. A closed dialog or a failure keeps the last result as it was.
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
                all_in_folder: true,
            },
            None => Start::Cancelled(files),
        });
    };
    // Taken out while this run uses it (the run is recorded, so no other call
    // for this message can look); put back on every way out but a run.
    let last = {
        let mut state = host.save_all_state();
        match state.finished.remove(&message.0) {
            Some(f) if f.view.files.iter().any(|x| x.state != FileState::Saved) => f,
            other => {
                if let Some(f) = other {
                    state.finished.insert(message.0, f);
                }
                return Err(nothing_to_try());
            }
        }
    };
    let unsaved = last
        .view
        .files
        .iter()
        .filter(|f| f.state != FileState::Saved)
        .count();
    let chosen = match again {
        Again::SameFolder => Ok(Some(last.folder.clone())),
        Again::OtherFolder => choose_folder(host, unsaved).await,
    };
    if let Ok(Some(folder)) = chosen {
        let any_saved = last.view.files.iter().any(|f| f.state == FileState::Saved);
        let all_in_folder = last.view.all_in_folder && (folder == last.folder || !any_saved);
        return Ok(Start::Go {
            folder,
            files: last.view.files,
            retry: true,
            all_in_folder,
        });
    }
    let files = last.view.files.clone();
    {
        let mut state = host.save_all_state();
        // Not put back once the app locked (locking forgot it on purpose).
        if !host.is_locked() {
            state.finished.entry(message.0).or_insert(last);
        }
    }
    chosen.map(|_| Start::Cancelled(files))
}

/// Saves the files of `todo` (indexes into `files`) one at a time with
/// `save`, in order, updating `files` and telling `publish` after each step.
/// One file's failure does not stop the rest; a folder failure stops at once;
/// `stopped` (Stop, or the app locked) is asked before each file and stops
/// before it. Returns how it ended and how many files were tried.
async fn run_files<F, Fut>(
    files: &mut [FileView],
    todo: &[usize],
    stopped: impl Fn() -> bool,
    mut publish: impl FnMut(&[FileView]),
    mut save: F,
) -> (SaveAllStatus, u32)
where
    F: FnMut(FileView) -> Fut,
    Fut: std::future::Future<Output = Result<String, FileNote>>,
{
    let mut tried = 0u32;
    for &i in todo {
        if stopped() {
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

/// Why a write failed, for the list: the folder when the temporary file could
/// not be made or written there (it would fail every file the same way), else
/// the file's own reason; a name that could not be used fails that file only.
pub fn note_of(e: WriteError) -> FileNote {
    match e {
        WriteError::TooLarge => FileNote::TooLarge,
        WriteError::TimedOut => FileNote::TimedOut,
        WriteError::Source => FileNote::Unreadable,
        WriteError::Name => FileNote::Name,
        WriteError::BadTarget | WriteError::Io => FileNote::Folder,
    }
}

#[cfg(test)]
#[path = "save_all_tests.rs"]
mod tests;
