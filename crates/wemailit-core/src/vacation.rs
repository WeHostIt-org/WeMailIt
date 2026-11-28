//! The Vacation Reply page's service (`design/mockups/vacation-reply.html`):
//! an account's vacation reply, kept in WeMailIt's own filter script
//! ([`crate::sieve::vacation`]) on its mail server over ManageSieve.
//!
//! [`OwnerHandle::vacation`](crate::OwnerHandle::vacation) reads it and
//! [`OwnerHandle::save_vacation`](crate::OwnerHandle::save_vacation) saves it.
//! Both use the filters' connection, sign-in, permits, time limit and
//! read-compare-write steps ([`crate::filters`]); a save replaces only the
//! vacation block and keeps the filter rules as they were read (and a filters
//! save keeps the vacation block). The version is the same as the filters'
//! ([`crate::filters::FilterSet::version`]): one script.
//!
//! - Off keeps the subject and the message in the script, never sent.
//! - A vacation reply in a script made elsewhere (SOGo) is read-only, shown
//!   as far as [`crate::sieve::vacation::read_foreign`] can read it.
//! - Without the `date` and `relational` extensions, dates are refused
//!   ([`VacationSaveOutcome::MissingExtensions`]); the reply then runs from
//!   saving until it is turned off.
//! - Whether the last day has passed is never decided here: an ended reply
//!   stays as saved until the person changes it.
//! - The stored time zone is the truth: a save without a zone of its own
//!   keeps it ([`crate::sieve::vacation::prepare_keeping`]).

use crate::error::Result;
use crate::filters::{self, Change, FilterContent, MadeElsewhere, SaveOutcome, Stored};
use crate::managesieve::{Capabilities, ManageSieveSession, WEMAILIT_SCRIPT};
use crate::sieve::vacation::{has_days, prepare_keeping, read_foreign, Foreign};
use crate::sieve::{read_ours, vacation_code, Vacation, VacationInput, VacationIssue};

/// An account's vacation reply, as
/// [`OwnerHandle::vacation`](crate::OwnerHandle::vacation) reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VacationInfo {
    /// The host the filters are kept on.
    pub host: String,
    /// The filter service's port.
    pub port: u16,
    /// Whether the account names its own filter server.
    pub custom_server: bool,
    /// The account's main address: always answered for.
    pub main_address: String,
    /// The account's known addresses that may be ticked (the main one
    /// first). WeMailIt knows no aliases yet: only the main address.
    pub addresses: Vec<String>,
    /// What was found.
    pub state: VacationState,
}

/// Whether the vacation reply could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VacationState {
    /// As [`crate::filters::FiltersState::Unavailable`].
    Unavailable,
    /// As [`crate::filters::FiltersState::SignInRefused`].
    SignInRefused,
    /// Read.
    Ready(Box<VacationSet>),
}

/// The vacation reply read from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VacationSet {
    /// The version of the active script (the same as the filters').
    pub version: String,
    /// Whether the server's Sieve has the `vacation` extension.
    pub supported: bool,
    /// Whether it has `date` and `relational`, so dates can be used.
    pub dates: bool,
    /// The reply, or the script made elsewhere.
    pub content: VacationContent,
    /// The stored Sieve text of WeMailIt's vacation block (Show Sieve Code).
    pub code: Option<String>,
}

/// What the active script holds, for the vacation reply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VacationContent {
    /// WeMailIt's script (or none): its vacation reply, if one was saved.
    Editable(Option<Vacation>),
    /// A script WeMailIt did not write: read-only.
    MadeElsewhere {
        /// The script, as the Filters page shows it.
        script: MadeElsewhere,
        /// What could be read of a vacation reply in it.
        found: Foreign,
    },
}

/// The vacation reply to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VacationSave {
    /// [`VacationSet::version`] as read.
    pub version: String,
    /// The IANA time zone the days are in. `None` keeps the zone of the
    /// reply as stored (refused while on when none is stored); only a zone
    /// named here changes it.
    pub time_zone: Option<String>,
    /// The form's fields.
    pub vacation: VacationInput,
}

/// What a vacation save did. Only [`VacationSaveOutcome::Saved`] changed
/// anything on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VacationSaveOutcome {
    /// Saved (or already exactly so: nothing was written).
    Saved {
        /// The vacation reply now.
        vacation: Box<VacationSet>,
        /// The reply as saved.
        saved: Box<Vacation>,
        /// The reply before this save, as read in it (`None`: there was
        /// none). For the audit events.
        replaced: Option<Box<Vacation>>,
        /// The server accepted the script with warnings, or
        /// `previous_not_kept`.
        warnings: bool,
        /// The script before could not be kept as `wemailit-previous`.
        previous_not_kept: bool,
    },
    /// Some fields are invalid: nothing was written (found before
    /// connecting).
    Invalid(Vec<VacationIssue>),
    /// The active script is not the version the page loaded.
    ChangedElsewhere,
    /// The active script was made elsewhere and is never overwritten.
    ReadOnly,
    /// The server lacks Sieve extensions the reply needs (`vacation`; with
    /// days, `date` and `relational`).
    MissingExtensions(Vec<String>),
    /// The server refused the script.
    NotAccepted {
        /// Over the server's limits.
        quota: bool,
    },
    /// Not enough room on the server.
    NoSpace,
    /// A script of this name that WeMailIt did not write is in the way.
    NameTaken(String),
    /// No usable filter service.
    Unavailable,
    /// The filter service refused the sign-in.
    SignInRefused,
}

/// The [`VacationSet`] for this active script.
fn view(caps: &Capabilities, active: Option<&(String, Vec<u8>)>) -> VacationSet {
    let version = filters::version_of(active.map(|(n, c)| (n.as_str(), c.as_slice())));
    let (content, code) = match active {
        None => (VacationContent::Editable(None), None),
        Some((name, bytes)) => match filters::content_of(name, bytes) {
            FilterContent::Editable { .. } => (
                VacationContent::Editable(read_ours(bytes).and_then(|o| o.vacation)),
                vacation_code(bytes),
            ),
            FilterContent::MadeElsewhere(script) => (
                VacationContent::MadeElsewhere {
                    script,
                    found: read_foreign(bytes),
                },
                None,
            ),
        },
    };
    VacationSet {
        version,
        supported: caps.has_extension("vacation"),
        dates: caps.has_extension("date") && caps.has_extension("relational"),
        content,
        code,
    }
}

/// Reads the vacation reply over a signed-in session.
pub(crate) async fn read(session: &mut ManageSieveSession) -> Result<VacationSet> {
    let (_scripts, active) = filters::current(session).await?;
    Ok(view(session.capabilities(), active.as_ref()))
}

/// Saves `request` (its fields already [`precheck`](crate::sieve::vacation::precheck)ed)
/// over a signed-in session, answering for `main` and the ticked ones of
/// `known`.
///
/// A request with days but without a time zone keeps the stored one
/// ([`prepare_keeping`]): the script is read first for it (a stale version
/// or a script made elsewhere is answered as such before the fields).
pub(crate) async fn save(
    session: &mut ManageSieveSession,
    request: &VacationSave,
    main: &str,
    known: &[String],
) -> Result<VacationSaveOutcome> {
    let mut stored = None;
    if request.time_zone.is_none() && has_days(&request.vacation) {
        let (_scripts, active) = filters::current(session).await?;
        let version = filters::version_of(active.as_ref().map(|(n, c)| (n.as_str(), c.as_slice())));
        if version != request.version {
            return Ok(VacationSaveOutcome::ChangedElsewhere);
        }
        if let Some((name, bytes)) = &active {
            match filters::content_of(name, bytes) {
                FilterContent::Editable { .. } => {
                    stored = read_ours(bytes)
                        .and_then(|o| o.vacation)
                        .and_then(|v| v.dates);
                }
                FilterContent::MadeElsewhere(_) => return Ok(VacationSaveOutcome::ReadOnly),
            }
        }
    }
    let vacation = match prepare_keeping(
        &request.vacation,
        request.time_zone.as_deref(),
        main,
        known,
        stored.as_ref(),
    ) {
        Ok(v) => v,
        Err(issues) => return Ok(VacationSaveOutcome::Invalid(issues)),
    };
    match filters::store(session, &request.version, Change::Vacation(&vacation)).await? {
        Stored::Refused(outcome) => Ok(refused(outcome)),
        Stored::Written(w) => {
            let w = *w;
            let set = view(&w.caps, Some(&(WEMAILIT_SCRIPT.to_owned(), w.script)));
            Ok(VacationSaveOutcome::Saved {
                vacation: Box::new(set),
                saved: Box::new(vacation),
                replaced: w.before.vacation.map(Box::new),
                warnings: w.warnings || w.previous_not_kept,
                previous_not_kept: w.previous_not_kept,
            })
        }
    }
}

fn refused(outcome: SaveOutcome) -> VacationSaveOutcome {
    match outcome {
        SaveOutcome::ChangedElsewhere => VacationSaveOutcome::ChangedElsewhere,
        SaveOutcome::MissingExtensions(e) => VacationSaveOutcome::MissingExtensions(e),
        SaveOutcome::NotAccepted { quota } => VacationSaveOutcome::NotAccepted { quota },
        SaveOutcome::NoSpace => VacationSaveOutcome::NoSpace,
        SaveOutcome::NameTaken(n) => VacationSaveOutcome::NameTaken(n),
        SaveOutcome::Unavailable => VacationSaveOutcome::Unavailable,
        SaveOutcome::SignInRefused => VacationSaveOutcome::SignInRefused,
        // A vacation save never checks rules; anything else is read-only.
        SaveOutcome::ReadOnly | SaveOutcome::Invalid(_) | SaveOutcome::Saved { .. } => {
            VacationSaveOutcome::ReadOnly
        }
    }
}
