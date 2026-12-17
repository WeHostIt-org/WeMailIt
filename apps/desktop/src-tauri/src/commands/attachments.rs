//! Saving an attachment: `mail_save_attachment`, the desktop's counterpart of
//! the server's `GET /mail/messages/{messageId}/attachments/{index}`.
//!
//! The window gives only the message id and the attachment's index (the
//! server route's two parameters), never a path or a file name. Rust then:
//!
//! 1. counts the save against the limits (the server's: 60 a minute, 2 at once),
//!    and checks the message is the local owner's;
//! 2. takes the attachment from the engine (from its body cache or the mail
//!    server, without marking the message read; at most
//!    `max_attachment_download_size`, 40 MiB, `413` above; within 30 seconds);
//! 3. opens the native Save dialog itself ([`SaveDialog`]; the window has no
//!    dialog or file permission), suggesting [`save_name`]: the engine's safe
//!    name ([`wemailit_core::file_name::safe_filename`]) made safe for Windows
//!    once more. Cancelling is a normal answer (`{"status":"cancelled"}`);
//! 4. writes the file where the person chose ([`write_file`]): into a new
//!    temporary file in the same folder, renamed over the chosen name only when
//!    everything was written, within the server's sending deadline (60 seconds
//!    plus one second per 64 KiB). On any failure the temporary file is removed,
//!    and nothing is left behind. The file is never opened or run. On Windows
//!    the temporary file is marked as coming from the internet before the rename
//!    ([`mark_from_internet`], the `Zone.Identifier` stream with `ZoneId=3`),
//!    where the volume allows it, so the chosen name never holds an unmarked
//!    file. The
//!    write counts as work in flight, so the app does not exit in the middle of
//!    it when the window closes.
//!
//! Errors have the server's shape and codes; logs carry the command name and
//! the error code only, never a file name or a path.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::file_name::{
    is_refused_by_windows, is_reserved_name, safe_filename, FALLBACK_FILENAME, MAX_FILENAME_CHARS,
};
use wemailit_core::{ErrorCode as MailCode, MessageId};

use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{id, json_size, parse, to_json, MailHost, MAX_ARGS_BYTES};

/// The attachment command names, with the pictures' file commands
/// ([`super::pictures::PICTURE_FILE_COMMANDS`]) and Save All
/// ([`super::save_all::SAVE_ALL_COMMANDS`]).
pub const ATTACHMENT_COMMANDS: &[&str] = &[
    "mail_save_attachment",
    "mail_picture_data",
    "mail_save_picture",
    "mail_save_pictures",
    "mail_save_attachments",
    "mail_save_attachments_progress",
    "mail_save_attachments_stop",
];

/// The largest piece written at once (the server's download frame).
pub const WRITE_CHUNK_BYTES: usize = 64 * 1024;

/// Asks the person where to save a file.
pub trait SaveDialog: Send + Sync + fmt::Debug {
    /// Shows the Save dialog with `suggested_name` and waits for the answer: the
    /// chosen path, or `None` when the person cancelled. Blocks; called on a
    /// blocking thread.
    fn choose(&self, suggested_name: &str) -> Option<PathBuf>;
}

/// `{ messageId, index }`: the attachment's message and its `index` from
/// `mail_body` (0-based).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveAttachmentArgs {
    /// Message id.
    pub message_id: i64,
    /// The attachment's index.
    pub index: i64,
}

/// How a save ended (a failure is an error instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveStatus {
    /// The file was written where the person chose.
    Saved,
    /// The person cancelled the Save dialog; nothing was written.
    Cancelled,
}

/// The result of `mail_save_attachment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SaveResultView {
    /// How it ended.
    pub status: SaveStatus,
}

/// The name the Save dialog suggests for an attachment the message calls
/// `engine_name`: [`safe_filename`] (the server's download name), then the
/// result checked once more for Windows ([`is_windows_safe_name`]) and cleaned
/// again if it somehow is not. Never empty, never a path.
pub fn save_name(engine_name: Option<&str>) -> String {
    let name = safe_filename(engine_name);
    if is_windows_safe_name(&name) {
        return name;
    }
    let again = safe_filename(Some(&name));
    if is_windows_safe_name(&again) {
        again
    } else {
        FALLBACK_FILENAME.to_owned()
    }
}

/// Whether Windows takes `name` as a plain file name in the chosen folder: not
/// empty, at most [`MAX_FILENAME_CHARS`] characters, no control character, no
/// path separator or other character Windows refuses, no device name (`CON`,
/// `NUL`, `COM1`…, with any extension), no leading or trailing dot or space,
/// and not `.` or `..`.
pub fn is_windows_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_FILENAME_CHARS
        && !name
            .chars()
            .any(|c| c.is_control() || is_refused_by_windows(c))
        && !is_reserved_name(name)
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
}

/// Why a file was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteError {
    /// More bytes than allowed.
    TooLarge,
    /// The deadline passed.
    TimedOut,
    /// The content could not be read to the end.
    Source,
    /// The chosen path is not a file in an existing folder.
    BadTarget,
    /// Writing or renaming failed.
    Io,
    /// The file was written in the folder but could not be given any of its
    /// names there ([`super::pictures::write_new_file`]): only that file
    /// failed, the folder works.
    Name,
}

impl WriteError {
    /// For the log.
    pub fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::TimedOut => "timed_out",
            Self::Source => "source_failed",
            Self::BadTarget => "bad_target",
            Self::Io => "io",
            Self::Name => "name_failed",
        }
    }
}

/// Writes `chunks` to `target`: into a new temporary file in `target`'s folder,
/// then renamed over `target` once every chunk was written and flushed to disk.
/// At most `max_bytes` bytes, done by `deadline`. On any failure (a chunk that
/// is an error, too many bytes, the deadline, a write or rename that fails) the
/// temporary file is removed and `target` is untouched. Returns the bytes
/// written.
///
/// `target` must be an absolute path to a file name in an existing folder; only
/// that folder is written to.
///
/// # Errors
///
/// See [`WriteError`].
pub fn write_file<I, B>(
    target: &Path,
    chunks: I,
    max_bytes: usize,
    deadline: Instant,
) -> Result<u64, WriteError>
where
    I: IntoIterator<Item = Result<B, WriteError>>,
    B: AsRef<[u8]>,
{
    let folder = match (target.parent(), target.file_name()) {
        (Some(folder), Some(_)) if target.is_absolute() && folder.is_dir() => folder,
        _ => return Err(WriteError::BadTarget),
    };
    if target.is_dir() {
        return Err(WriteError::BadTarget);
    }
    // Removed when dropped: on every early return below.
    let mut part = tempfile::Builder::new()
        .prefix(".wemailit-")
        .suffix(".part")
        .tempfile_in(folder)
        .map_err(|_| WriteError::Io)?;
    let mut written = 0usize;
    for chunk in chunks {
        let chunk = chunk?;
        let bytes = chunk.as_ref();
        written = written.saturating_add(bytes.len());
        if written > max_bytes {
            return Err(WriteError::TooLarge);
        }
        if Instant::now() > deadline {
            return Err(WriteError::TimedOut);
        }
        part.write_all(bytes).map_err(|_| WriteError::Io)?;
    }
    part.as_file_mut().sync_all().map_err(|_| WriteError::Io)?;
    if Instant::now() > deadline {
        return Err(WriteError::TimedOut);
    }
    // The mark goes on the temporary file, before the rename: the stream moves
    // with the file, so it never exists under the chosen name without the
    // mark, and the stream's path is never built from the chosen name.
    mark_from_internet(part.path());
    // On failure the error holds the temporary file, which is removed with it.
    part.persist(target).map_err(|_| WriteError::Io)?;
    Ok(u64::try_from(written).unwrap_or(u64::MAX))
}

/// The Mark of the Web: the `Zone.Identifier` stream Windows reads to know a
/// file came from the internet (zone 3), so Windows (`SmartScreen`, Office's
/// Protected View, the "unblock" check) treats a saved attachment as it treats
/// a downloaded file.
pub const ZONE_IDENTIFIER: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

/// Writes [`ZONE_IDENTIFIER`] to `target`'s `Zone.Identifier` alternate data
/// stream (Windows only). Returns whether it was written. [`write_file`] calls
/// it on its temporary file, before renaming that into place. A volume without
/// alternate data streams (FAT32, exFAT, many network shares) cannot take it;
/// that is not an error, the file is still saved.
pub fn mark_from_internet(target: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut stream = target.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let written = std::fs::write(PathBuf::from(stream), ZONE_IDENTIFIER).is_ok();
        if !written {
            tracing::debug!(
                command = "mail_save_attachment",
                code = "zone_identifier_not_written",
                "the saved attachment could not be marked as coming from the internet"
            );
        }
        written
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        false
    }
}

/// How long writing `length` bytes may take: `base` plus one second per `rate`
/// bytes, rounded up (the server's `send_time`).
pub fn write_time(base: Duration, rate: u64, length: usize) -> Duration {
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    base + Duration::from_secs(length.div_ceil(rate.max(1)))
}

/// Runs command `name` with `args`.
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not an attachment
/// command.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    // A locked app answers nothing, before the arguments are read.
    let result = match host.check_unlocked() {
        Ok(()) => run(host, name, args).await,
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        // The command and the code only: never arguments, names or paths.
        if err.status >= 500 {
            tracing::warn!(command = name, code = err.code.as_str(), "command failed");
        } else {
            tracing::debug!(command = name, code = err.code.as_str(), "command refused");
        }
    }
    result
}

async fn run(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    if json_size(&args, MAX_ARGS_BYTES) > MAX_ARGS_BYTES {
        return Err(CommandError::payload_too_large());
    }
    match name {
        "mail_save_attachment" => to_json(save(host, parse(args)?).await),
        name if super::pictures::PICTURE_FILE_COMMANDS.contains(&name) => {
            super::pictures::dispatch(host, name, args).await
        }
        name if super::save_all::SAVE_ALL_COMMANDS.contains(&name) => {
            super::save_all::dispatch(host, name, args).await
        }
        _ => Err(CommandError::not_found()),
    }
}

fn too_large() -> CommandError {
    CommandError::new(
        413,
        ErrorCode::MessageTooLarge,
        "This attachment is larger than WeMailIt downloads.",
    )
}

fn not_saved() -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        "The attachment could not be saved there. Choose another folder and try again.",
    )
}

fn timed_out() -> CommandError {
    CommandError::new(
        504,
        ErrorCode::MailServerTimeout,
        "Saving the attachment took too long. Try again.",
    )
}

async fn save(host: &MailHost, args: SaveAttachmentArgs) -> Result<SaveResultView, CommandError> {
    let message = MessageId(id(args.message_id)?);
    // Digits only on the server: anything else is "not found".
    let index = u32::try_from(args.index).map_err(|_| CommandError::not_found())?;
    // Counted first, so probing ids costs from the same budget.
    host.hit_download()?;
    let mail = host.mail()?;
    let policy = host.policy();
    // The owner-scoped lookup first, as on the server.
    mail.message(message).await.map_err(|e| mail_error(&e))?;
    let slot = host.download_slot()?;
    let content = match tokio::time::timeout(
        policy.download_fetch_time,
        mail.fetch_attachment(message, index),
    )
    .await
    {
        Ok(Ok(content)) => content,
        Ok(Err(e)) if e.code == MailCode::TooLarge => return Err(too_large()),
        Ok(Err(e)) => return Err(mail_error(&e)),
        Err(_) => {
            return Err(CommandError::new(
                504,
                ErrorCode::MailServerTimeout,
                "The mail server did not answer in time.",
            ))
        }
    };
    let max = host.engine()?.limits().max_attachment_download_size;
    if content.data.len() > max {
        return Err(too_large());
    }
    let name = save_name(content.filename.as_deref());
    let dialog: Arc<dyn SaveDialog> = host.save_dialog()?;
    let chosen = tokio::task::spawn_blocking(move || dialog.choose(&name))
        .await
        .map_err(|_| CommandError::internal())?;
    let Some(target) = chosen else {
        return Ok(SaveResultView {
            status: SaveStatus::Cancelled,
        });
    };
    let data = content.data;
    let deadline = Instant::now()
        + write_time(
            policy.download_send_time,
            policy.download_min_rate,
            data.len(),
        );
    // From here the write counts as work in flight: closing the window does
    // not let the app exit before the file is written (or removed).
    let guard = host.in_flight().start();
    let written = tokio::task::spawn_blocking(move || {
        // The save counts until its file is written or removed.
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
                command = "mail_save_attachment",
                code = err.code(),
                "writing the attachment failed"
            );
            Err(match err {
                WriteError::TooLarge => too_large(),
                WriteError::TimedOut => timed_out(),
                WriteError::Source | WriteError::BadTarget | WriteError::Io | WriteError::Name => {
                    not_saved()
                }
            })
        }
    }
}

/// The native Save dialog, over the app's main window.
pub struct NativeSaveDialog<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> NativeSaveDialog<R> {
    /// The dialog for `app`'s main window.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> fmt::Debug for NativeSaveDialog<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeSaveDialog")
    }
}

impl<R: tauri::Runtime> SaveDialog for NativeSaveDialog<R> {
    fn choose(&self, suggested_name: &str) -> Option<PathBuf> {
        use tauri::Manager as _;
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save Attachment")
            .set_file_name(suggested_name)
            .set_can_create_directories(true);
        if let Ok(downloads) = self.app.path().download_dir() {
            dialog = dialog.set_directory(downloads);
        }
        if let Some(window) = self.app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.save_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
            || std::env::temp_dir().join("wemailit-desktop-tests"),
            PathBuf::from,
        );
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = base.join(format!("save-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::path::absolute(dir).unwrap()
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn names_are_safe_for_windows_for_every_shared_vector() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../api/file-name-vectors.json"))
                .unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() > 50);
        for case in cases {
            let raw = case[0].as_str();
            let expected = case[1].as_str().unwrap();
            let name = save_name(raw);
            // The server's download name, unchanged...
            assert_eq!(name, expected, "{raw:?}");
            // ...which Windows takes as a plain name.
            assert!(is_windows_safe_name(&name), "{raw:?}: {name:?}");
        }
    }

    #[test]
    fn names_never_reach_another_folder_or_a_device() {
        for (raw, expected) in [
            (
                Some("..\\..\\Windows\\System32\\evil.dll"),
                "_.._Windows_System32_evil.dll",
            ),
            (Some("../../etc/passwd"), "_.._etc_passwd"),
            (Some("C:\\Users\\x\\a.txt"), "C__Users_x_a.txt"),
            (Some("\\\\server\\share\\a.exe"), "__server_share_a.exe"),
            (Some("CON"), "_CON"),
            (Some("nul.txt"), "_nul.txt"),
            (Some("com1"), "_com1"),
            (Some("LPT9.tar.gz"), "_LPT9.tar.gz"),
            (Some("report.pdf.  "), "report.pdf"),
            (Some("report..."), "report"),
            (Some("a\u{0}b\u{1f}c\u{7f}.txt"), "a_b_c_.txt"),
            (Some("invoice\u{202E}fdp.exe"), "invoice_fdp.exe"),
            (Some("   "), FALLBACK_FILENAME),
            (Some("..."), FALLBACK_FILENAME),
            (Some(""), FALLBACK_FILENAME),
            (None, FALLBACK_FILENAME),
        ] {
            let name = save_name(raw);
            assert_eq!(name, expected, "{raw:?}");
            assert!(is_windows_safe_name(&name), "{name:?}");
            assert!(!name.contains(['/', '\\', ':']), "{name:?}");
        }
        let long = save_name(Some(&format!("{}.pdf", "x".repeat(500))));
        assert_eq!(long.chars().count(), MAX_FILENAME_CHARS);
        assert_eq!(Path::new(&long).extension(), Some("pdf".as_ref()));
    }

    #[test]
    fn the_windows_check_refuses_what_windows_refuses() {
        for bad in [
            "", ".", "..", "a/b", "a\\b", "a:b", "a*", "a?", "a\"", "a<", "a>", "a|", "a\u{1}",
            "CON", "con.txt", "COM1.x", "x.", "x ", " x", ".x",
        ] {
            assert!(!is_windows_safe_name(bad), "{bad:?}");
        }
        assert!(!is_windows_safe_name(&"a".repeat(MAX_FILENAME_CHARS + 1)));
        for good in [
            "a",
            "report.pdf",
            "Grüße.csv",
            "名前.txt",
            "CONSOLE.txt",
            "a b.c",
        ] {
            assert!(is_windows_safe_name(good), "{good:?}");
        }
    }

    #[test]
    fn a_file_is_written_whole_and_renamed_into_place() {
        let dir = test_dir("ok");
        let target = dir.join("out.bin");
        let data = vec![7u8; 200_000];
        let n = write_file(
            &target,
            data.chunks(WRITE_CHUNK_BYTES).map(Ok::<_, WriteError>),
            1 << 20,
            later(),
        )
        .unwrap();
        assert_eq!(n, 200_000);
        assert_eq!(std::fs::read(&target).unwrap(), data);
        assert_eq!(entries(&dir), ["out.bin"]);
        // Saving again over it replaces it (the dialog asked first).
        write_file(&target, [Ok::<_, WriteError>(b"new")], 10, later()).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(entries(&dir), ["out.bin"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A saved file carries the Mark of the Web where the volume has alternate
    /// data streams (NTFS; the test directory is on one in CI and on G:).
    #[cfg(windows)]
    #[test]
    fn a_saved_file_is_marked_as_coming_from_the_internet() {
        let dir = test_dir("zone");
        let target = dir.join("invoice.pdf");
        write_file(&target, [Ok::<_, WriteError>(b"%PDF")], 10, later()).unwrap();
        let mut stream = target.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Ok(mark) = std::fs::read(PathBuf::from(&stream)) {
            assert_eq!(mark, ZONE_IDENTIFIER);
            assert_eq!(
                std::str::from_utf8(&mark).unwrap(),
                "[ZoneTransfer]\r\nZoneId=3\r\n"
            );
            // The file itself is unchanged and alone in the folder.
            assert_eq!(std::fs::read(&target).unwrap(), b"%PDF");
            assert_eq!(entries(&dir), ["invoice.pdf"]);
        } else {
            // No alternate data streams on this volume: the save worked, and
            // the mark is simply not there.
            assert!(!mark_from_internet(&target));
            eprintln!("skipped: the test directory's volume has no alternate data streams");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The mark is written on the temporary file `write_file` creates (still
    /// open, under its temporary name) and moves with it when it is renamed
    /// into place, so the chosen name never holds an unmarked file.
    #[cfg(windows)]
    #[test]
    fn the_mark_goes_on_the_temporary_file_and_moves_with_the_rename() {
        let dir = test_dir("zone-part");
        let target = dir.join("report.docx");
        let mut part = tempfile::Builder::new()
            .prefix(".wemailit-")
            .suffix(".part")
            .tempfile_in(&dir)
            .unwrap();
        part.write_all(b"PK").unwrap();
        let stream_of = |path: &Path| {
            let mut stream = path.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            PathBuf::from(stream)
        };
        if mark_from_internet(part.path()) {
            assert_eq!(
                std::fs::read(stream_of(part.path())).unwrap(),
                ZONE_IDENTIFIER
            );
            part.persist(&target).unwrap();
            assert_eq!(std::fs::read(stream_of(&target)).unwrap(), ZONE_IDENTIFIER);
            assert_eq!(std::fs::read(&target).unwrap(), b"PK");
            assert_eq!(entries(&dir), ["report.docx"]);
        } else {
            eprintln!("skipped: the test directory's volume has no alternate data streams");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failure_mid_stream_leaves_nothing_behind() {
        let dir = test_dir("fail");
        let target = dir.join("out.bin");
        let chunks = vec![
            Ok(vec![1u8; WRITE_CHUNK_BYTES]),
            Ok(vec![2u8; WRITE_CHUNK_BYTES]),
            Err(WriteError::Source),
            Ok(vec![3u8; 10]),
        ];
        assert_eq!(
            write_file(&target, chunks, 1 << 20, later()),
            Err(WriteError::Source)
        );
        assert_eq!(entries(&dir), Vec::<String>::new());
        // An existing file of that name is left as it was.
        std::fs::write(&target, b"keep").unwrap();
        let chunks = vec![Ok(vec![1u8; 10]), Err(WriteError::Source)];
        assert!(write_file(&target, chunks, 1 << 20, later()).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert_eq!(entries(&dir), ["out.bin"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn too_many_bytes_or_a_passed_deadline_are_refused() {
        let dir = test_dir("limits");
        let target = dir.join("out.bin");
        let data = vec![0u8; 1000];
        assert_eq!(
            write_file(
                &target,
                data.chunks(100).map(Ok::<_, WriteError>),
                999,
                later()
            ),
            Err(WriteError::TooLarge)
        );
        assert_eq!(entries(&dir), Vec::<String>::new());
        let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(
            write_file(&target, [Ok::<_, WriteError>(b"x")], 10, past),
            Err(WriteError::TimedOut)
        );
        assert_eq!(entries(&dir), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_file_in_an_existing_folder_is_a_target() {
        let dir = test_dir("targets");
        let ok = |p: &Path| write_file(p, [Ok::<_, WriteError>(b"x")], 10, later());
        assert_eq!(ok(Path::new("relative.txt")), Err(WriteError::BadTarget));
        assert_eq!(
            ok(&dir.join("missing").join("a.txt")),
            Err(WriteError::BadTarget)
        );
        assert_eq!(ok(&dir), Err(WriteError::BadTarget));
        assert_eq!(entries(&dir), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_write_deadline_is_the_servers() {
        let base = Duration::from_secs(60);
        assert_eq!(write_time(base, 65_536, 0), base);
        assert_eq!(write_time(base, 65_536, 1), base + Duration::from_secs(1));
        assert_eq!(
            write_time(base, 65_536, 40 << 20),
            base + Duration::from_secs(640)
        );
    }

    #[test]
    fn arguments_are_the_message_and_the_index_only() {
        assert!(serde_json::from_value::<SaveAttachmentArgs>(
            serde_json::json!({ "messageId": 1, "index": 0 })
        )
        .is_ok());
        for bad in [
            serde_json::json!({ "messageId": 1, "index": 0, "path": "C:\\x" }),
            serde_json::json!({ "messageId": 1, "index": 0, "fileName": "x" }),
            serde_json::json!({ "messageId": 1 }),
            serde_json::json!({ "messageId": "1", "index": 0 }),
        ] {
            assert!(serde_json::from_value::<SaveAttachmentArgs>(bad).is_err());
        }
    }
}
