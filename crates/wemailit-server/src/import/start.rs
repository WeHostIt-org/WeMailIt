//! The start-up check of the two old files together.
//!
//! An install from before PostgreSQL kept its data in two SQLite files in the
//! data directory: `server.db` (people, settings, sign-ins) and `mail.db`
//! (the mail store). The first start against an empty PostgreSQL database
//! imports both ([`super::server`], then [`super::mail`]). When only one of
//! them is there, importing it alone would set the other store up empty next
//! to it, and the missing file could then never be imported (a store in use
//! ignores an old file). So [`check_old_files`] refuses to start, before
//! either import commits and changing nothing, unless the administrator
//! states with [`IMPORT_WITHOUT_VAR`] that the missing file really does not
//! exist.

use std::path::Path;

use anyhow::{bail, Result};
use wemailit_sql::PgConfig;

use super::regular_file_at;

/// The variable with which the administrator states that one old file really
/// does not exist (`mail.db` or `server.db`), so the other is imported alone.
pub const IMPORT_WITHOUT_VAR: &str = "WEMAILIT_IMPORT_WITHOUT";

/// The variable that sets the base of SQLite's time budget for both imports,
/// in minutes (see [`StartOptions::sqlite_minutes`]).
pub const IMPORT_SQLITE_MINUTES_VAR: &str = "WEMAILIT_IMPORT_SQLITE_MINUTES";

/// Largest [`IMPORT_SQLITE_MINUTES_VAR`]: one day.
pub const MAX_SQLITE_MINUTES: u32 = 1440;

/// One of the two old files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OldFile {
    /// `server.db`: the server's own data.
    ServerDb,
    /// `mail.db`: the mail store.
    MailDb,
}

impl OldFile {
    /// The file's name in the data directory.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::ServerDb => crate::legacy_sqlite::DB_FILE_NAME,
            Self::MailDb => crate::mail::MAIL_DB_FILE_NAME,
        }
    }

    /// The other file.
    fn other(self) -> Self {
        match self {
            Self::ServerDb => Self::MailDb,
            Self::MailDb => Self::ServerDb,
        }
    }

    /// [`IMPORT_WITHOUT_VAR`]'s value: `mail.db` or `server.db` (nothing
    /// set, or only spaces: `None`).
    ///
    /// # Errors
    ///
    /// Any other value.
    pub fn parse_without(value: Option<&str>) -> Result<Option<Self>> {
        match value.map(str::trim) {
            None | Some("") => Ok(None),
            Some(v) if v == Self::MailDb.file_name() => Ok(Some(Self::MailDb)),
            Some(v) if v == Self::ServerDb.file_name() => Ok(Some(Self::ServerDb)),
            Some(other) => bail!(
                "{IMPORT_WITHOUT_VAR} must be mail.db or server.db (the old file that really \
                 does not exist), got {other:?}"
            ),
        }
    }
}

/// The administrator's settings for the imports at start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// [`IMPORT_WITHOUT_VAR`]: the old file the administrator states does not
    /// exist, so the other is imported alone.
    pub without: Option<OldFile>,
    /// [`IMPORT_SQLITE_MINUTES_VAR`]: the base of SQLite's time budget for
    /// opening and checking an old file, in minutes, for both imports. `None`
    /// keeps each import's own default (2 minutes for `server.db`; 10 minutes
    /// plus 1 per GiB, at most 6 hours, for `mail.db`).
    pub sqlite_minutes: Option<u32>,
}

impl StartOptions {
    /// [`Self::sqlite_minutes`] as a duration.
    pub fn sqlite_time(&self) -> Option<std::time::Duration> {
        self.sqlite_minutes
            .map(|m| std::time::Duration::from_mins(u64::from(m)))
    }
}

/// Checks the two old files together before either import runs: refuses to
/// start, changing nothing, when exactly one of `server.db` and `mail.db` is
/// in `data_dir`, it would be imported (its store's schema is not in use) and
/// the missing file's store is not in use either, unless `options.without`
/// names the missing file. Refuses too when `options.without` names a file
/// that is there. With only `mail.db` and the opt-out, logs that there are no
/// people and First Time Setup will be offered.
///
/// Connects to the database only when exactly one file is there.
///
/// # Errors
///
/// The refusals above (each names the file and says what to do), a path
/// that is not a regular file, or database errors.
pub fn check_old_files(
    data_dir: &Path,
    server: &PgConfig,
    mail: &PgConfig,
    options: &StartOptions,
) -> Result<()> {
    let server_there = regular_file_at(&data_dir.join(OldFile::ServerDb.file_name()))?;
    let mail_there = regular_file_at(&data_dir.join(OldFile::MailDb.file_name()))?;
    let there = |f: OldFile| match f {
        OldFile::ServerDb => server_there,
        OldFile::MailDb => mail_there,
    };
    if let Some(without) = options.without {
        if there(without) {
            bail!(
                "{IMPORT_WITHOUT_VAR}={name} says there is no old {name}, but {path} is there. \
                 Nothing was changed. Remove {IMPORT_WITHOUT_VAR} so it is imported, or move \
                 the file out of the data directory if it must not be (see docs/install.md, \
                 \"Both Files, Or One\")",
                name = without.file_name(),
                path = data_dir.join(without.file_name()).display()
            );
        }
    }
    let present = match (server_there, mail_there) {
        (true, false) => OldFile::ServerDb,
        (false, true) => OldFile::MailDb,
        _ => {
            if let Some(without) = options.without {
                tracing::info!(
                    "{IMPORT_WITHOUT_VAR}={} has no effect: there is no old file to import \
                     alone; it can be removed",
                    without.file_name()
                );
            }
            return Ok(());
        }
    };
    let missing = present.other();
    let config = |f: OldFile| match f {
        OldFile::ServerDb => server,
        OldFile::MailDb => mail,
    };
    // A store in use does not import its file (it is ignored with a warning,
    // or its renames are finished), and a store in use for the missing file
    // means it was imported or set up before: nothing is lost either way.
    if crate::store::schema_in_use(config(present))?
        || crate::store::schema_in_use(config(missing))?
    {
        return Ok(());
    }
    if options.without == Some(missing) {
        match missing {
            OldFile::ServerDb => tracing::warn!(
                "{IMPORT_WITHOUT_VAR}=server.db: importing the old mail.db alone. There is no \
                 old server.db, so WeMailIt has no people: First Time Setup will be offered \
                 and a setup code is written to this log. The imported mail belongs to no one \
                 until people are set up again"
            ),
            OldFile::MailDb => tracing::warn!(
                "{IMPORT_WITHOUT_VAR}=mail.db: importing the old server.db alone. There is no \
                 old mail.db, so the mail store starts empty and every mailbox syncs again"
            ),
        }
        return Ok(());
    }
    let (lost, after) = match missing {
        OldFile::MailDb => ("the mail store would be set up empty", "mail kept in it"),
        OldFile::ServerDb => (
            "the server's data would start empty (no people: First Time Setup would be \
             offered)",
            "people, settings and sign-ins kept in it",
        ),
    };
    bail!(
        "the data directory {dir} holds the old {present_name} but no {missing_name}. Both are \
         imported into PostgreSQL at the first start; with {missing_name} missing, {lost}, and \
         {after} could never be imported later. Nothing was changed. Copy the old \
         {missing_name} (and any {missing_name}-journal, {missing_name}-wal and \
         {missing_name}-shm beside it) into the data directory and start again. If the old \
         install really had no {missing_name}, set {IMPORT_WITHOUT_VAR}={missing_name} to \
         import {present_name} alone (see docs/install.md, \"Both Files, Or One\")",
        dir = data_dir.display(),
        present_name = present.file_name(),
        missing_name = missing.file_name(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_opt_out_takes_only_the_two_file_names() {
        assert_eq!(OldFile::parse_without(None).unwrap(), None);
        assert_eq!(OldFile::parse_without(Some(" ")).unwrap(), None);
        assert_eq!(
            OldFile::parse_without(Some("mail.db")).unwrap(),
            Some(OldFile::MailDb)
        );
        assert_eq!(
            OldFile::parse_without(Some(" server.db ")).unwrap(),
            Some(OldFile::ServerDb)
        );
        for bad in ["mail", "MAIL.DB", "both", "server.db,mail.db", "../mail.db"] {
            assert!(OldFile::parse_without(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_budget_is_in_minutes() {
        assert_eq!(StartOptions::default().sqlite_time(), None);
        let o = StartOptions {
            sqlite_minutes: Some(30),
            ..StartOptions::default()
        };
        assert_eq!(o.sqlite_time(), Some(std::time::Duration::from_mins(30)));
    }
}
