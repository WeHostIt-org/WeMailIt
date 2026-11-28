//! Where the desktop app keeps its data.
//!
//! By default everything lives in Tauri's **local** (not roaming) app data
//! directory, `<local app data>/org.wehostit.wemailit` (on Windows
//! `%LOCALAPPDATA%\org.wehostit.wemailit`):
//!
//! - `mail.db` (plus SQLite's `-wal` and `-shm` files): the mail store,
//! - `wemailit.log` and `wemailit.log.1`: the size-capped log,
//! - `wemailit.lock`: held while the app runs, so a second process cannot open
//!   the same database (see [`crate::engine_host`]),
//! - `sync-settings.json`: how often mail syncs by itself (Settings → Mail;
//!   see [`crate::commands::mail::SYNC_SETTINGS_FILE`]).
//!
//! Account passwords are not here: they are in the operating system's credential
//! store ([`crate::secrets`]).
//!
//! For development and tests, [`DATA_DIR_ENV`] (an absolute path) replaces the
//! directory.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Environment variable that replaces the data directory (absolute path).
pub const DATA_DIR_ENV: &str = "WEMAILIT_DESKTOP_DATA_DIR";
/// The mail database's file name inside the data directory.
pub const DATABASE_FILE: &str = "mail.db";
/// The log file's name inside the data directory.
pub const LOG_FILE: &str = "wemailit.log";
/// The instance lock file's name inside the data directory.
pub const LOCK_FILE: &str = "wemailit.lock";

/// The data directory, once chosen and created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    dir: PathBuf,
}

impl DataPaths {
    /// The data directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The mail database.
    pub fn database(&self) -> PathBuf {
        self.dir.join(DATABASE_FILE)
    }

    /// The log file.
    pub fn log_file(&self) -> PathBuf {
        self.dir.join(LOG_FILE)
    }

    /// The instance lock file.
    pub fn lock_file(&self) -> PathBuf {
        self.dir.join(LOCK_FILE)
    }
}

/// Why no data directory could be prepared.
#[derive(Debug)]
pub enum DataDirError {
    /// [`DATA_DIR_ENV`] is set to a relative path.
    OverrideNotAbsolute(PathBuf),
    /// No override and the platform has no local app data directory.
    NoDefault,
    /// The directory could not be created.
    Create {
        /// The directory.
        dir: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
}

impl DataDirError {
    /// The directory concerned, if one was chosen.
    pub fn dir(&self) -> Option<&Path> {
        match self {
            Self::OverrideNotAbsolute(dir) | Self::Create { dir, .. } => Some(dir),
            Self::NoDefault => None,
        }
    }
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OverrideNotAbsolute(dir) => write!(
                f,
                "{DATA_DIR_ENV} must be an absolute path, not {}",
                dir.display()
            ),
            Self::NoDefault => f.write_str("this system has no local app data directory"),
            Self::Create { dir, source } => {
                write!(f, "could not create {}: {source}", dir.display())
            }
        }
    }
}

impl std::error::Error for DataDirError {}

/// Chooses the data directory: the override when set and not empty (it must be
/// absolute), otherwise `default` (Tauri's local app data directory).
///
/// # Errors
///
/// [`DataDirError::OverrideNotAbsolute`] or [`DataDirError::NoDefault`].
pub fn select_data_dir(
    override_value: Option<OsString>,
    default: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf, DataDirError> {
    match override_value.filter(|value| !value.is_empty()) {
        Some(value) => {
            let dir = PathBuf::from(value);
            if dir.is_absolute() {
                Ok(dir)
            } else {
                Err(DataDirError::OverrideNotAbsolute(dir))
            }
        }
        None => default().ok_or(DataDirError::NoDefault),
    }
}

/// Creates `dir` (and its parents) if missing.
///
/// # Errors
///
/// [`DataDirError::Create`] when it cannot be created.
pub fn prepare(dir: PathBuf) -> Result<DataPaths, DataDirError> {
    match std::fs::create_dir_all(&dir) {
        Ok(()) => Ok(DataPaths { dir }),
        Err(source) => Err(DataDirError::Create { dir, source }),
    }
}

/// [`select_data_dir`] with the process environment, then [`prepare`].
///
/// # Errors
///
/// As [`select_data_dir`] and [`prepare`].
pub fn resolve(default: impl FnOnce() -> Option<PathBuf>) -> Result<DataPaths, DataDirError> {
    prepare(select_data_dir(std::env::var_os(DATA_DIR_ENV), default)?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh directory for one test under this crate's own temporary folder
    /// (`WEMAILIT_DESKTOP_TEST_DIR`, or the system temp dir), never the real
    /// profile.
    pub(crate) fn test_dir(name: &str) -> PathBuf {
        let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
            || std::env::temp_dir().join("wemailit-desktop-tests"),
            PathBuf::from,
        );
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        base.join(format!("{name}-{}-{nanos}", std::process::id()))
    }

    fn absolute(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"G:\data\{name}"))
        } else {
            PathBuf::from(format!("/data/{name}"))
        }
    }

    #[test]
    fn default_is_used_without_an_override() {
        let dir = select_data_dir(None, || Some(absolute("default"))).unwrap();
        assert_eq!(dir, absolute("default"));
        // An empty value counts as unset.
        let dir = select_data_dir(Some(OsString::new()), || Some(absolute("default"))).unwrap();
        assert_eq!(dir, absolute("default"));
    }

    #[test]
    fn an_absolute_override_replaces_the_default() {
        let dir = select_data_dir(Some(absolute("override").into_os_string()), || {
            panic!("the default must not be asked for")
        })
        .unwrap();
        assert_eq!(dir, absolute("override"));
    }

    #[test]
    fn a_relative_override_is_refused() {
        let err = select_data_dir(Some("relative/dir".into()), || Some(absolute("x"))).unwrap_err();
        assert!(matches!(err, DataDirError::OverrideNotAbsolute(_)), "{err}");
        assert!(err.to_string().contains(DATA_DIR_ENV));
    }

    #[test]
    fn no_default_is_an_error() {
        let err = select_data_dir(None, || None).unwrap_err();
        assert!(matches!(err, DataDirError::NoDefault));
        assert!(err.dir().is_none());
    }

    #[test]
    fn prepare_creates_the_directory_and_names_the_files() {
        let dir = test_dir("prepare").join("nested");
        let paths = prepare(dir.clone()).unwrap();
        assert!(dir.is_dir());
        assert_eq!(paths.database(), dir.join("mail.db"));
        assert_eq!(paths.log_file(), dir.join("wemailit.log"));
        assert_eq!(paths.lock_file(), dir.join("wemailit.lock"));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn prepare_reports_a_directory_that_cannot_be_created() {
        let base = test_dir("prepare-fail");
        std::fs::create_dir_all(&base).unwrap();
        let file = base.join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let err = prepare(file.join("below")).unwrap_err();
        assert!(matches!(err, DataDirError::Create { .. }), "{err}");
        assert_eq!(err.dir(), Some(file.join("below").as_path()));
        std::fs::remove_dir_all(base).unwrap();
    }
}
