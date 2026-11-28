//! The Filters page's service: an account's filter rules, read from and saved
//! to its mail server over ManageSieve ([`crate::managesieve`]), as
//! [`crate::sieve`] rules.
//!
//! [`OwnerHandle::filters`](crate::OwnerHandle::filters) reads them and
//! [`OwnerHandle::save_filters`](crate::OwnerHandle::save_filters) saves them.
//! Both connect to the account's own mail host (its IMAP host) on port 4190
//! with STARTTLS, sign in with the account's saved user name and password, and
//! hold one of the owner's connection permits while they do.
//!
//! # Reading
//!
//! `LISTSCRIPTS`, then `GETSCRIPT` of the active script, then
//! [`crate::sieve::read_script`]:
//!
//! - no active script, or an active `wemailit` or `wemailit-previous` that is
//!   empty or exactly what WeMailIt wrote: the rules are
//!   [`FilterContent::Editable`];
//! - anything else (made in SOGo, Roundcube, by hand, a WeMailIt script someone
//!   changed, a newer format, and any active script with another name, even
//!   an empty one or one holding WeMailIt's rules):
//!   [`FilterContent::MadeElsewhere`], **read-only**. It is shown as it is and
//!   never edited, merged, replaced, imported or switched off.
//!
//! A server without a filter service is a normal state
//! ([`FiltersState::Unavailable`]), and so is one that refuses the sign-in for
//! filters although mail works ([`FiltersState::SignInRefused`]).
//!
//! # Saving: read, compare, write
//!
//! 1. The rules are checked ([`crate::sieve::validate_rules`], and the size
//!    of their script) before anything is connected to.
//! 2. The active script is read again; if its [`FilterSet::version`] (a hash
//!    of its name and content, opaque to clients) is not the one the page
//!    loaded, nothing is saved ([`SaveOutcome::ChangedElsewhere`]). A script
//!    made elsewhere is never overwritten ([`SaveOutcome::ReadOnly`]).
//! 3. More enabled forwards than the server's `MAXREDIRECTS` are refused
//!    ([`SaveOutcome::Invalid`]). The script is written for the server's
//!    extensions: one the rules need and the server lacks refuses the save
//!    ([`SaveOutcome::MissingExtensions`]); the section's `require` check
//!    ([`crate::sieve::SieveSection::check_host_requires`]) runs on it.
//! 4. An inactive `wemailit` or a `wemailit-previous` WeMailIt did not write
//!    is never replaced ([`SaveOutcome::NameTaken`]). `CHECKSCRIPT` (when the
//!    server has it) and `HAVESPACE` for both scripts.
//! 5. `LISTSCRIPTS` and `GETSCRIPT` of the active script once more: any
//!    difference from step 2 is [`SaveOutcome::ChangedElsewhere`].
//! 6. `PUTSCRIPT wemailit` (refused: nothing has changed), then
//!    `SETACTIVE wemailit` unless it is active already, then `PUTSCRIPT
//!    wemailit-previous` with the rules that were in effect before (the
//!    active `wemailit`'s; none when the active script was empty or there
//!    was none, and nothing to write when `wemailit-previous` itself was
//!    active). A failure of that last step is still
//!    [`SaveOutcome::Saved`], with `previous_not_kept`.
//!
//! `SETACTIVE` is only ever sent when there is no active script or the active
//! one is `wemailit` or WeMailIt's own `wemailit-previous`: another program's
//! script is never switched off. Nothing is ever deleted: the client has no
//! `DELETESCRIPT`. Saving the rules exactly as they are writes nothing, so the
//! previous version is not lost to an empty save.
//!
//! There is no compare-and-swap in ManageSieve: a change made elsewhere in
//! the round trip between step 5 and the write in step 6 is overwritten.
//!
//! # No server text
//!
//! The server's own words (its reasons for refusing a sign-in, a script or a
//! command) are never returned or logged: outcomes and errors carry codes and
//! WeMailIt's wording only ([`crate::Error::ManageSieve`]).

use crate::error::{Error, Result};
use crate::managesieve::{
    Capabilities, ManageSieveSession, ScriptInfo, ScriptVerdict, SpaceVerdict, PREVIOUS_SCRIPT,
    WEMAILIT_SCRIPT,
};
use crate::sieve::vacation::vacation_requires;
use crate::sieve::{
    forward_limit_warning, forward_problems, read_ours, read_script, required_extensions,
    validate_rules, write_script_full, write_script_with, write_section_full, Elsewhere,
    ForwardLimitWarning, OurScript, Rule, RuleProblem, ScriptReading, Vacation, WriteOptions,
};

/// The longest [`FilterSet::version`] a save may name.
pub const MAX_VERSION_CHARS: usize = 128;

/// The longest script text of a [`MadeElsewhere`] returned, in bytes
/// ([`crate::sieve::MAX_SCRIPT_BYTES`]).
pub const MAX_SHOWN_SCRIPT_BYTES: usize = crate::sieve::MAX_SCRIPT_BYTES;

/// An account's filters, as [`OwnerHandle::filters`](crate::OwnerHandle::filters)
/// reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Filters {
    /// The host the filters are kept on: the account's filter server
    /// setting, else its IMAP host.
    pub host: String,
    /// The filter service's port: the account's setting, else 4190.
    pub port: u16,
    /// Whether the account names its own filter server (Server Settings).
    pub custom_server: bool,
    /// What was found there.
    pub state: FiltersState,
}

/// Whether the account's filters could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FiltersState {
    /// The mail server has no filter service WeMailIt can use: nothing
    /// answered on port 4190, something answered that is not ManageSieve, or
    /// it offers no encrypted connection. A normal state, not an error.
    Unavailable,
    /// The filter service refused the account's user name and password
    /// although they are the ones mail uses (Sieve access switched off for the
    /// mailbox, or an app password that does not allow it).
    SignInRefused,
    /// Read.
    Ready(FilterSet),
}

/// The filters read from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilterSet {
    /// The version of the active script: give it back to
    /// [`OwnerHandle::save_filters`](crate::OwnerHandle::save_filters).
    /// Opaque (a hash of the active script's name and content).
    pub version: String,
    /// The scripts on the server, in the server's order.
    pub scripts: Vec<ScriptInfo>,
    /// The rules, or the script made elsewhere.
    pub content: FilterContent,
    /// Whether the server's Sieve has the `mime` extension (Has An
    /// Attachment).
    pub attachments: bool,
    /// The server's `MAXREDIRECTS`, if it announces one.
    pub max_redirects: Option<u32>,
    /// More enabled forwarding rules than the server carries out for one
    /// message.
    pub forward_limit: Option<ForwardLimitWarning>,
    /// For editable rules, the stored Sieve text of each rule, in the same
    /// order ([`crate::sieve::rule_code`]; Show Sieve Code). Empty when the
    /// script was made elsewhere or there is none.
    pub code: Vec<String>,
}

/// What the active script holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilterContent {
    /// WeMailIt's rules (none when there is no active script or it is empty).
    Editable {
        /// In order.
        rules: Vec<Rule>,
    },
    /// A script WeMailIt did not write: read-only.
    MadeElsewhere(MadeElsewhere),
}

/// A script made elsewhere, shown read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MadeElsewhere {
    /// The script's name.
    pub script: String,
    /// Why WeMailIt cannot edit it.
    pub reason: Elsewhere,
    /// Its text (invalid UTF-8 replaced), when it is at most
    /// [`MAX_SHOWN_SCRIPT_BYTES`].
    pub text: Option<String>,
    /// Whether it seems to send mail elsewhere: `redirect`, `notify` or
    /// `include` appears as code (outside comments and strings). A
    /// tokeniser's check, not a Sieve parser.
    pub forwards_mail: bool,
}

/// The rules to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiltersSave {
    /// [`FilterSet::version`] as read.
    pub version: String,
    /// The whole list, in order.
    pub rules: Vec<Rule>,
}

/// What a save did. Only [`SaveOutcome::Saved`] changed anything on the
/// server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SaveOutcome {
    /// Saved (or already exactly so: nothing was written).
    Saved {
        /// The filters now.
        filters: FilterSet,
        /// The server accepted the script with warnings (not shown: the
        /// server's text is never returned), or `previous_not_kept`.
        warnings: bool,
        /// The rules that were in effect before this save, as read from the
        /// server in this save (empty without an active script or with an
        /// empty one): what a caller compares the new rules with, e.g. to
        /// record forwards added or removed.
        replaced: Vec<Rule>,
        /// The new rules are live, but the rules before could not be kept as
        /// `wemailit-previous`.
        previous_not_kept: bool,
    },
    /// Some rules are invalid: nothing was written. Found before connecting,
    /// or, for more forwards than the server's `MAXREDIRECTS`, once
    /// connected.
    Invalid(Vec<RuleProblem>),
    /// The active script is not the version the page loaded.
    ChangedElsewhere,
    /// The active script was made elsewhere and is never overwritten.
    ReadOnly,
    /// The rules need Sieve extensions the server lacks.
    MissingExtensions(Vec<String>),
    /// The server refused the script (`CHECKSCRIPT` or `PUTSCRIPT`).
    NotAccepted {
        /// Over the server's limits (a `QUOTA` response code).
        quota: bool,
    },
    /// Not enough room on the server (`HAVESPACE`).
    NoSpace,
    /// A script of this name that WeMailIt did not write is in the way.
    NameTaken(String),
    /// As [`FiltersState::Unavailable`].
    Unavailable,
    /// As [`FiltersState::SignInRefused`].
    SignInRefused,
}

/// The version of the active script: SHA-256 of its name, a NUL and its
/// content, in hex; `none` without an active script.
pub(crate) fn version_of(active: Option<(&str, &[u8])>) -> String {
    let Some((name, content)) = active else {
        return "none".to_owned();
    };
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(name.as_bytes());
    ctx.update(&[0]);
    ctx.update(content);
    let digest = ctx.finish();
    digest.as_ref().iter().fold(String::new(), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Whether `err` (from connecting) means the server has no usable filter
/// service, rather than a failure worth reporting: nothing accepted the
/// connection, nothing answered, the answer was not ManageSieve, or no
/// encryption is offered. A name that does not resolve, a certificate that
/// does not verify or the connect policy are errors.
pub(crate) fn is_unavailable(err: &Error) -> bool {
    match err {
        Error::Connect { source, .. } => match source.as_ref() {
            Error::Io { context, .. } => *context != crate::error::RESOLVING,
            Error::Timeout(_) | Error::Protocol(_) | Error::Insecure(_) => true,
            _ => false,
        },
        _ => false,
    }
}

/// Reads the scripts and the active one.
pub(crate) async fn current(
    session: &mut ManageSieveSession,
) -> Result<(Vec<ScriptInfo>, Option<(String, Vec<u8>)>)> {
    let scripts = session.list_scripts().await?;
    let active = match scripts.iter().find(|s| s.active) {
        Some(script) => {
            // A name WeMailIt cannot send back (a control character, too
            // long): the server's, not something the client can fix.
            crate::managesieve::check_script_name(&script.name).map_err(|_| {
                Error::protocol("ManageSieve: the active script has a name WeMailIt cannot use")
            })?;
            // Gone between the two commands: as good as empty.
            let content = session.get_script(&script.name).await?.unwrap_or_default();
            Some((script.name.clone(), content))
        }
        None => None,
    };
    Ok((scripts, active))
}

/// Reads the account's filters over a signed-in session.
pub(crate) async fn read(session: &mut ManageSieveSession) -> Result<FilterSet> {
    let (scripts, active) = current(session).await?;
    Ok(view(session.capabilities(), scripts, active.as_ref()))
}

/// Whether WeMailIt may take over an active script of this name: its own
/// `wemailit` and `wemailit-previous` only.
fn is_our_name(name: &str) -> bool {
    name == WEMAILIT_SCRIPT || name == PREVIOUS_SCRIPT
}

/// What the active script `name` holding `bytes` is. A script of another
/// name is read-only even when it is empty or holds exactly WeMailIt's
/// rules: it belongs to the program that named it (and making `wemailit`
/// active would switch that program's script off).
pub(crate) fn content_of(name: &str, bytes: &[u8]) -> FilterContent {
    let elsewhere = |reason| {
        let text = (bytes.len() <= MAX_SHOWN_SCRIPT_BYTES)
            .then(|| String::from_utf8_lossy(bytes).into_owned());
        FilterContent::MadeElsewhere(MadeElsewhere {
            script: name.to_owned(),
            reason,
            text,
            forwards_mail: seems_to_forward(bytes),
        })
    };
    match read_script(bytes) {
        ScriptReading::Ours(rules) if is_our_name(name) => FilterContent::Editable { rules },
        ScriptReading::Nothing { .. } if is_our_name(name) => {
            FilterContent::Editable { rules: Vec::new() }
        }
        ScriptReading::Ours(_) => elsewhere(Elsewhere::Changed),
        ScriptReading::Nothing { .. } => elsewhere(Elsewhere::NotWeMailIt),
        ScriptReading::MadeElsewhere { reason, .. } => elsewhere(reason),
    }
}

/// The [`FilterSet`] for these scripts and active script.
fn view(
    caps: &Capabilities,
    scripts: Vec<ScriptInfo>,
    active: Option<&(String, Vec<u8>)>,
) -> FilterSet {
    let version = version_of(active.map(|(n, c)| (n.as_str(), c.as_slice())));
    let content = match active {
        None => FilterContent::Editable { rules: Vec::new() },
        Some((name, bytes)) => content_of(name, bytes),
    };
    let forward_limit = match &content {
        FilterContent::Editable { rules } => forward_limit_warning(rules, caps.max_redirects),
        FilterContent::MadeElsewhere(_) => None,
    };
    let code = match (&content, active) {
        (FilterContent::Editable { .. }, Some((_, bytes))) => crate::sieve::rule_code(bytes),
        _ => Vec::new(),
    };
    FilterSet {
        version,
        scripts,
        content,
        attachments: caps.has_extension("mime"),
        max_redirects: caps.max_redirects,
        forward_limit,
        code,
    }
}

/// Commands that send mail elsewhere (`redirect`, `notify` of `enotify`) or
/// may run another script that does (`include`).
const FORWARDING_COMMANDS: [&str; 4] = ["redirect", "notify", "enotify", "include"];

/// Whether `script` seems to send mail elsewhere: one of
/// [`FORWARDING_COMMANDS`] appears as a word of code, outside comments
/// (`#` to the end of the line, `/* … */`), quoted strings and multi-line
/// strings (`text:` up to a line holding only `.`). A tokeniser, not a Sieve
/// parser: it errs on the side of saying yes.
fn seems_to_forward(script: &[u8]) -> bool {
    let b = script;
    let word_byte = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let line_end = |from: usize| {
        b[from..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| from + p + 1)
    };
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => i = line_end(i),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = b[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(b.len(), |p| i + 2 + p + 2);
            }
            b'"' => {
                i += 1;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            c if word_byte(c) => {
                let start = i;
                while i < b.len() && word_byte(b[i]) {
                    i += 1;
                }
                let word = &b[start..i];
                if word.eq_ignore_ascii_case(b"text") && b.get(i) == Some(&b':') {
                    // A multi-line string: from the next line to a line of
                    // only ".".
                    i = line_end(i);
                    while i < b.len() {
                        let end = line_end(i);
                        let line = &b[i..end];
                        i = end;
                        let line = line.strip_suffix(b"\n").unwrap_or(line);
                        let line = line.strip_suffix(b"\r").unwrap_or(line);
                        if line == b"." {
                            break;
                        }
                    }
                } else if FORWARDING_COMMANDS
                    .iter()
                    .any(|c| word.eq_ignore_ascii_case(c.as_bytes()))
                {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

/// Checks the rules before anything is connected to: [`validate_rules`], and
/// that their script is not too large (written with the default options;
/// the server's may make it a little larger, which the save checks again).
///
/// # Errors
///
/// The script would be too large: [`crate::sieve::SCRIPT_FIELD`].
pub(crate) fn check(save: &FiltersSave) -> Result<Option<SaveOutcome>> {
    if let Err(problems) = validate_rules(&save.rules) {
        return Ok(Some(SaveOutcome::Invalid(problems)));
    }
    write_script_with(&save.rules, WriteOptions::default())?;
    Ok(None)
}

/// Whether `content` is empty or only white space: nothing to keep.
fn is_blank(content: &[u8]) -> bool {
    String::from_utf8_lossy(content).trim().is_empty()
}

/// Saves over a signed-in session (see the module docs). `check` has passed.
///
/// Nothing is written before the first `PUTSCRIPT wemailit`; an outcome
/// other than [`SaveOutcome::Saved`] means nothing was written. An error
/// after that `PUTSCRIPT` may leave the new rules stored but not active, or
/// active without the copy of the rules before. A vacation reply in the
/// script is kept as it is.
pub(crate) async fn save(
    session: &mut ManageSieveSession,
    request: &FiltersSave,
) -> Result<SaveOutcome> {
    match store(session, &request.version, Change::Rules(&request.rules)).await? {
        Stored::Refused(outcome) => Ok(outcome),
        Stored::Written(w) => {
            let w = *w;
            Ok(SaveOutcome::Saved {
                filters: view(
                    &w.caps,
                    w.scripts,
                    Some(&(WEMAILIT_SCRIPT.to_owned(), w.script)),
                ),
                warnings: w.warnings || w.previous_not_kept,
                replaced: w.before.rules,
                previous_not_kept: w.previous_not_kept,
            })
        }
    }
}

/// What a save changes in WeMailIt's script; the other part is kept as read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Change<'a> {
    /// The filter rules (the vacation reply is kept).
    Rules(&'a [Rule]),
    /// The vacation reply (the rules are kept).
    Vacation(&'a Vacation),
}

/// A script [`store`] wrote (or found exactly so).
#[derive(Debug)]
pub(crate) struct Written {
    /// The server's capabilities.
    pub caps: Capabilities,
    /// The scripts now.
    pub scripts: Vec<ScriptInfo>,
    /// The active `wemailit` script now.
    pub script: Vec<u8>,
    /// The server accepted it with warnings.
    pub warnings: bool,
    /// The script before could not be kept as `wemailit-previous`.
    pub previous_not_kept: bool,
    /// What WeMailIt's script held before (empty without one).
    pub before: OurScript,
}

/// What [`store`] did.
#[derive(Debug)]
pub(crate) enum Stored {
    /// Written, or already exactly so.
    Written(Box<Written>),
    /// Nothing was written; never [`SaveOutcome::Saved`].
    Refused(SaveOutcome),
}

/// The read, compare, write steps of a save (see the module docs), for the
/// rules or the vacation reply: the part `change` names is replaced, the
/// other is kept as it was read.
#[allow(clippy::too_many_lines)] // the steps of one save, in order
pub(crate) async fn store(
    session: &mut ManageSieveSession,
    expected_version: &str,
    change: Change<'_>,
) -> Result<Stored> {
    let refused = |o| Ok(Stored::Refused(o));
    let (scripts, active) = current(session).await?;
    let version = version_of(active.as_ref().map(|(n, c)| (n.as_str(), c.as_slice())));
    if version != expected_version {
        return refused(SaveOutcome::ChangedElsewhere);
    }
    let caps = session.capabilities().clone();
    // Only `wemailit`, WeMailIt's own `wemailit-previous`, or no active
    // script at all, may be replaced as the active one.
    if let FilterContent::MadeElsewhere(_) = view(&caps, Vec::new(), active.as_ref()).content {
        return refused(SaveOutcome::ReadOnly);
    }
    let before = active
        .as_ref()
        .and_then(|(_, c)| read_ours(c))
        .unwrap_or_default();
    let (rules, vacation): (&[Rule], Option<&Vacation>) = match change {
        Change::Rules(rules) => (rules, before.vacation.as_ref()),
        Change::Vacation(v) => (&before.rules, Some(v)),
    };
    if let Change::Rules(rules) = change {
        if let Err(problems) = forward_problems(rules, caps.max_redirects) {
            return refused(SaveOutcome::Invalid(problems));
        }
    }
    let mut needed = vacation.map_or_else(Vec::new, vacation_requires);
    needed.extend(required_extensions(rules));
    let missing = caps.missing_extensions(&needed);
    if !missing.is_empty() {
        let mut names: Vec<String> = Vec::new();
        for m in missing {
            if !names.iter().any(|n| n == m) {
                names.push(m.to_owned());
            }
        }
        return refused(SaveOutcome::MissingExtensions(names));
    }
    let options = WriteOptions::for_server(&caps.sieve_extensions);
    let section = write_section_full(rules, vacation, options)?;
    // WeMailIt's script is the section's host: it requires exactly what the
    // section does, never `variables` or `encoded-character`.
    section.check_host_requires(&section.requires)?;
    let script = write_script_full(rules, vacation, options)?.into_bytes();

    let active_name = active.as_ref().map(|(n, _)| n.as_str());
    if let Some((WEMAILIT_SCRIPT, content)) = active.as_ref().map(|(n, c)| (n.as_str(), c)) {
        if *content == script {
            // Exactly as stored: nothing to write, so the previous version
            // is not lost to an empty save.
            return Ok(Stored::Written(Box::new(Written {
                caps,
                scripts,
                script,
                warnings: false,
                previous_not_kept: false,
                before,
            })));
        }
    }
    // An inactive `wemailit` that WeMailIt did not write is never replaced.
    if active_name != Some(WEMAILIT_SCRIPT) && scripts.iter().any(|s| s.name == WEMAILIT_SCRIPT) {
        let existing = session
            .get_script(WEMAILIT_SCRIPT)
            .await?
            .unwrap_or_default();
        if let ScriptReading::MadeElsewhere { .. } = read_script(&existing) {
            return refused(SaveOutcome::NameTaken(WEMAILIT_SCRIPT.to_owned()));
        }
    }
    // The rules in effect before this save, kept as `wemailit-previous`:
    // the active `wemailit` (an active `wemailit-previous` already is that
    // copy; an empty script or none leaves nothing to keep).
    let keep = match &active {
        Some((name, content)) if name == WEMAILIT_SCRIPT && !is_blank(content) => {
            Some(content.clone())
        }
        _ => None,
    };
    if keep.is_some() && scripts.iter().any(|s| s.name == PREVIOUS_SCRIPT) {
        let previous = session
            .get_script(PREVIOUS_SCRIPT)
            .await?
            .unwrap_or_default();
        if let ScriptReading::MadeElsewhere { .. } = read_script(&previous) {
            return refused(SaveOutcome::NameTaken(PREVIOUS_SCRIPT.to_owned()));
        }
    }

    let mut warnings = false;
    if caps.can_check_scripts() {
        match session.check_script(&script).await? {
            ScriptVerdict::Accepted { warnings: w } => warnings = w.is_some(),
            ScriptVerdict::Rejected { code, .. } => return refused(not_accepted(code.as_deref())),
        }
    }
    let size = |bytes: &[u8]| u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if let SpaceVerdict::NotEnough { .. } =
        session.have_space(WEMAILIT_SCRIPT, size(&script)).await?
    {
        return refused(SaveOutcome::NoSpace);
    }
    if let Some(old) = &keep {
        if let SpaceVerdict::NotEnough { .. } =
            session.have_space(PREVIOUS_SCRIPT, size(old)).await?
        {
            return refused(SaveOutcome::NoSpace);
        }
    }

    // Read again right before the first write: a change made elsewhere
    // since the first read is not overwritten. (ManageSieve has no
    // compare-and-swap: a change in the round trip from here to the write is
    // still possible.)
    if current(session).await? != (scripts.clone(), active.clone()) {
        return refused(SaveOutcome::ChangedElsewhere);
    }

    // 1. The new rules. Refused: nothing has changed.
    match session.put_script(WEMAILIT_SCRIPT, &script).await? {
        ScriptVerdict::Accepted { warnings: w } => warnings |= w.is_some(),
        ScriptVerdict::Rejected { code, .. } => return refused(not_accepted(code.as_deref())),
    }
    // 2. Made active, unless they already are.
    if active_name != Some(WEMAILIT_SCRIPT) {
        session.set_active(Some(WEMAILIT_SCRIPT)).await?;
    }
    // 3. The rules before, kept. The new ones are live: a failure here is a
    // saved with a warning, not a failed save.
    let mut previous_not_kept = false;
    if let Some(old) = &keep {
        match session.put_script(PREVIOUS_SCRIPT, old).await {
            Ok(ScriptVerdict::Accepted { .. }) => {}
            Ok(ScriptVerdict::Rejected { .. }) => previous_not_kept = true,
            Err(e) => {
                tracing::warn!(error = %Error::sieve(e), "the filters before were not kept");
                previous_not_kept = true;
            }
        }
    }
    let scripts = match session.list_scripts().await {
        Ok(listed) => listed,
        Err(e) => {
            tracing::debug!(error = %Error::sieve(e), "listing the scripts after a save");
            expected_listing(scripts, keep.is_some() && !previous_not_kept)
        }
    };
    Ok(Stored::Written(Box::new(Written {
        caps,
        scripts,
        script,
        warnings,
        previous_not_kept,
        before,
    })))
}

/// The scripts as a save left them, when they cannot be listed again:
/// `wemailit` active, `wemailit-previous` there when it was kept.
fn expected_listing(mut scripts: Vec<ScriptInfo>, kept: bool) -> Vec<ScriptInfo> {
    for script in &mut scripts {
        script.active = script.name == WEMAILIT_SCRIPT;
    }
    for (name, wanted) in [(WEMAILIT_SCRIPT, true), (PREVIOUS_SCRIPT, kept)] {
        if wanted && !scripts.iter().any(|s| s.name == name) {
            scripts.push(ScriptInfo {
                name: name.to_owned(),
                active: name == WEMAILIT_SCRIPT,
            });
        }
    }
    scripts
}

fn is_quota(code: Option<&str>) -> bool {
    code.is_some_and(|c| c == "QUOTA" || c.starts_with("QUOTA/"))
}

fn not_accepted(code: Option<&str>) -> SaveOutcome {
    SaveOutcome::NotAccepted {
        quota: is_quota(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_hashes_of_name_and_content() {
        assert_eq!(version_of(None), "none");
        let a = version_of(Some(("wemailit", b"keep;")));
        assert_eq!(a.len(), 64);
        assert_ne!(a, version_of(Some(("other", b"keep;"))));
        assert_ne!(a, version_of(Some(("wemailit", b"keep; "))));
        assert_eq!(a, version_of(Some(("wemailit", b"keep;"))));
    }

    #[test]
    fn forwarding_outside_comments_is_noticed() {
        assert!(seems_to_forward(
            b"if true {\r\n  redirect \"a@b.example\";\r\n}"
        ));
        assert!(seems_to_forward(b"REDIRECT :copy \"x@y.example\";"));
        assert!(!seems_to_forward(b"# redirect \"a@b.example\";\nkeep;"));
        assert!(!seems_to_forward(b"fileinto \"redirects\";"));
        // A `#` inside a string is no comment.
        assert!(seems_to_forward(
            b"if true { fileinto \"#x\"; redirect \"a@b.example\"; }"
        ));
        // Block comments, also over lines, and strings are not code.
        assert!(!seems_to_forward(b"/* redirect */ keep;"));
        assert!(!seems_to_forward(
            b"/* a\r\n redirect \"x@y\";\r\n */ keep;"
        ));
        assert!(seems_to_forward(b"/* x */ redirect \"a@b.example\";"));
        assert!(!seems_to_forward(b"fileinto \"a\\\" redirect \\\"\";"));
        assert!(!seems_to_forward(b"require \"enotify\"; keep;"));
        // `/*` and `#` inside a string start nothing.
        assert!(seems_to_forward(b"fileinto \"/*\"; redirect \"a@b\";"));
        // Multi-line strings, up to a line of only ".".
        assert!(!seems_to_forward(
            b"vacation text:\r\nredirect me # not code\r\n.\r\n;"
        ));
        assert!(seems_to_forward(
            b"vacation text: # c\r\nhello\r\n..\r\n.\r\nredirect \"a@b\";"
        ));
        // The other ways to send mail elsewhere.
        assert!(seems_to_forward(
            b"notify :message \"x\" \"mailto:a@b.example\";"
        ));
        assert!(seems_to_forward(b"include :personal \"other\";"));
        assert!(!seems_to_forward(b"keep; # include \"x\""));
        assert!(!seems_to_forward(b"/* unterminated redirect"));
    }

    #[test]
    fn only_a_missing_service_is_unavailable() {
        let connect = |e| Error::connect("ManageSieve")(e);
        assert!(is_unavailable(&connect(Error::Io {
            context: "connecting to the server",
            message: "refused".into(),
        })));
        assert!(is_unavailable(&connect(Error::Timeout("connecting"))));
        assert!(is_unavailable(&connect(Error::protocol("not sieve"))));
        assert!(is_unavailable(&connect(Error::Insecure("no".into()))));
        assert!(!is_unavailable(&connect(Error::Io {
            context: crate::error::RESOLVING,
            message: "unknown".into(),
        })));
        assert!(!is_unavailable(&connect(Error::Tls("bad".into()))));
        assert!(!is_unavailable(&connect(Error::PolicyDenied("no".into()))));
        assert!(!is_unavailable(&Error::AuthenticationFailed("no".into())));
    }
}
