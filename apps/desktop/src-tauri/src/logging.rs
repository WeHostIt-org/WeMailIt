//! Logging: a size-capped file in the data directory, plus standard error in
//! debug builds.
//!
//! The file is `wemailit.log`; when the next line would take it past
//! [`MAX_LOG_BYTES`] it is renamed to `wemailit.log.1` (replacing the previous
//! one) and a new file is started, so the log never takes more than about twice
//! that. Nothing secret and no mail content is logged: the engine logs error
//! codes, ids and counts, and this crate logs paths and fixed text only. The level
//! comes from `WEMAILIT_LOG` (a `tracing` filter, default `info`).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Environment variable with the log filter.
pub const LOG_ENV: &str = "WEMAILIT_LOG";
/// Size at which the log file is rotated.
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// A log file that rotates itself at a size limit.
#[derive(Debug)]
pub struct CappedLog {
    path: PathBuf,
    max: u64,
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    file: Option<File>,
    written: u64,
}

impl CappedLog {
    /// Opens (appends to) `path`, rotating at `max` bytes.
    ///
    /// # Errors
    ///
    /// When the file cannot be opened.
    pub fn open(path: PathBuf, max: u64) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata()?.len();
        Ok(Self {
            path,
            max,
            state: Mutex::new(State {
                file: Some(file),
                written,
            }),
        })
    }

    /// The rotated file's path (`<path>.1`).
    pub fn rotated_path(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(".1");
        PathBuf::from(name)
    }

    fn write_line(&self, buf: &[u8]) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("log lock poisoned"))?;
        let len = buf.len() as u64;
        if state.written > 0 && state.written + len > self.max {
            // Close before renaming: Windows cannot rename an open file.
            state.file = None;
            let rotated = self.rotated_path();
            let _ = std::fs::remove_file(&rotated);
            std::fs::rename(&self.path, &rotated)?;
            state.file = Some(
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&self.path)?,
            );
            state.written = 0;
        }
        if state.file.is_none() {
            // A failed rotation left no file: try to reopen.
            state.file = Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?,
            );
        }
        state
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("no log file"))?
            .write_all(buf)?;
        state.written += len;
        Ok(())
    }
}

/// One `tracing` writer over a [`CappedLog`].
struct LogWriter(Arc<CappedLog>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_line(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Installs the global subscriber: the capped file at `log_file` (when given and
/// it can be opened) and, in debug builds, standard error. Returns whether the
/// file is in use. Calling it again does nothing.
pub fn init(log_file: Option<&Path>) -> bool {
    let filter = || EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_| EnvFilter::new("info"));
    let log = log_file.and_then(|path| CappedLog::open(path.to_owned(), MAX_LOG_BYTES).ok());
    let file_in_use = log.is_some();
    let file_layer = log.map(|log| {
        let log = Arc::new(log);
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || LogWriter(Arc::clone(&log)))
            .with_filter(filter())
    });
    let stderr_layer = cfg!(debug_assertions).then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(io::stderr)
            .with_filter(filter())
    });
    let installed = tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .is_ok();
    installed && file_in_use
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::test_dir;

    #[test]
    fn the_log_rotates_at_the_limit_and_keeps_one_old_file() {
        let dir = test_dir("log");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.log");
        let log = CappedLog::open(path.clone(), 100).unwrap();
        let line = [b'a'; 40];
        log.write_line(&line).unwrap();
        log.write_line(&line).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 80);
        // The third line would pass 100 bytes: the file is rotated first.
        log.write_line(&line).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 40);
        assert_eq!(std::fs::metadata(log.rotated_path()).unwrap().len(), 80);
        for _ in 0..5 {
            log.write_line(&line).unwrap();
        }
        assert!(std::fs::metadata(&path).unwrap().len() <= 100);
        assert!(std::fs::metadata(log.rotated_path()).unwrap().len() <= 100);
        drop(log);
        // Reopening continues counting from the existing size.
        let log = CappedLog::open(path.clone(), 100).unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        log.write_line(&line).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= before.max(40) + 40);
        drop(log);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
