//! Turns [`Rule`]s into a Sieve script (RFC 5228).
//!
//! # Why no user text can inject Sieve
//!
//! - Every piece of user text (values, header names, folder names, addresses)
//!   is written as a Sieve quoted string by [`quoted`], which escapes `\` and
//!   `"`, the only characters that end or alter a quoted string. Validation
//!   ([`validate_rules`]) also refuses control characters (CR, LF, NUL, tab,
//!   DEL, C1) everywhere, so a value is always on one line.
//! - Begins With and Ends With escape `*`, `?` and `\` before the quoting
//!   ([`wildcard_literal`]), so what was typed is matched literally.
//! - The script never requires `variables` or `encoded-character`, so `${…}`
//!   in a value is plain text. A [`SieveSection`] put into someone else's
//!   script must be checked first ([`SieveSection::check_host_requires`]).
//! - Forwarding addresses are ASCII dot-atoms at host names, so no invisible
//!   or bidi character can hide in one.
//! - Rule names and the rule's data go only into the `# wemailit:rule` comment
//!   line as JSON, which escapes every control character: the comment cannot
//!   end early.
//! - Header names are limited to printable ASCII without `:` (RFC 5322
//!   field names), rule ids to `[A-Za-z0-9_-]`.

use std::fmt::Write as _;

use super::model::{
    required_extensions, Action, Condition, MatchKind, Rule, SizeOp, SizeUnit, TextOp,
};
use super::vacation::{
    has_expansion_text as vacation_expansion, vacation_requires, validate_vacation, write_vacation,
    Guards, Vacation, VacationIssue,
};
use super::{
    FORMAT_VERSION, MAX_ACTIONS, MAX_ADDRESS_BYTES, MAX_CONDITIONS, MAX_FOLDER_BYTES, MAX_FORWARDS,
    MAX_HEADER_NAME_BYTES, MAX_NAME_CHARS, MAX_RULES, MAX_SCRIPT_BYTES, MAX_VALUE_BYTES,
    RULE_PREFIX, SECTION_BEGIN, SECTION_END,
};

/// Sieve line break.
const CRLF: &str = "\r\n";

/// Which part of a rule a [`RuleProblem`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "part", content = "index", rename_all = "snake_case")]
pub enum RuleField {
    /// The rule's id.
    Id,
    /// The rule's name.
    Name,
    /// The condition list as a whole.
    Conditions,
    /// Condition number `n` (0-based).
    Condition(usize),
    /// The action list as a whole.
    Actions,
    /// Action number `n` (0-based).
    Action(usize),
}

/// What is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Problem {
    /// The id is empty, too long or has characters other than `[A-Za-z0-9_-]`.
    #[error("The rule id is not valid.")]
    BadId,
    /// Two rules share an id.
    #[error("Two rules have the same id.")]
    DuplicateId,
    /// The name is empty or only spaces.
    #[error("Give the rule a name.")]
    EmptyName,
    /// Longer than allowed.
    #[error("This is too long.")]
    TooLong,
    /// A control character (line break, tab, …) in text.
    #[error("Line breaks and other control characters are not allowed here.")]
    ControlCharacter,
    /// No conditions.
    #[error("Add at least one condition.")]
    NoConditions,
    /// Nothing to look for.
    #[error("Enter what to look for.")]
    EmptyValue,
    /// Not a header name.
    #[error("Enter a header name without spaces, such as List-Id.")]
    BadHeaderName,
    /// Size out of range.
    #[error("Enter a whole number, such as 10.")]
    BadSize,
    /// No actions.
    #[error("Add at least one action.")]
    NoActions,
    /// No folder chosen.
    #[error("Choose a folder.")]
    NoFolder,
    /// The folder name looks like IMAP's modified UTF-7 (`Entw&APw-rfe`), not
    /// the decoded name Sieve needs.
    #[error("The folder name is in IMAP's encoded form; use the decoded name.")]
    EncodedFolder,
    /// More than one Move To Folder.
    #[error("A message can only be moved to one folder. Use Copy To Folder for the others.")]
    TwoMoves,
    /// Move To Folder and Delete together.
    #[error("Choose either Move To Folder or Delete, not both.")]
    MoveAndTrash,
    /// Not one full address.
    #[error("Enter one full email address, such as name@example.net.")]
    BadAddress,
    /// More than one Forward To.
    #[error("A rule can forward to one address only.")]
    TwoForwards,
    /// More than [`MAX_CONDITIONS`] conditions.
    #[error("Use at most {} conditions in a rule.", MAX_CONDITIONS)]
    TooManyConditions,
    /// More than [`MAX_ACTIONS`] actions.
    #[error("Use at most {} actions in a rule.", MAX_ACTIONS)]
    TooManyActions,
    /// An enabled forwarding rule past the script's limit
    /// ([`MAX_FORWARDS`], or the server's `MAXREDIRECTS` when smaller).
    #[error("Too many rules forward mail. Turn some of them off, or forward from fewer rules.")]
    TooManyForwards,
}

/// One validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RuleProblem {
    /// Index of the rule in the list.
    pub rule: usize,
    /// Which part of it.
    pub field: RuleField,
    /// What is wrong.
    pub problem: Problem,
}

/// Why rules could not be written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WriteError {
    /// One or more rules are invalid; nothing was written.
    #[error("{} filter rule problem(s), the first: {}", .0.len(), .0.first().map_or(String::new(), |p| p.problem.to_string()))]
    Invalid(Vec<RuleProblem>),
    /// More than [`MAX_RULES`] rules.
    #[error("more than {MAX_RULES} filter rules")]
    TooManyRules,
    /// The section may not go into a script that requires `extension`
    /// (`variables` or `encoded-character`): some user text contains `${`,
    /// which that script would expand. See [`SieveSection`].
    #[error(
        "the filter rules cannot go into a script that uses the Sieve \"{extension}\" extension"
    )]
    WouldExpand {
        /// The host script's extension, lower case.
        extension: String,
    },
    /// The script would be larger than [`MAX_SCRIPT_BYTES`].
    #[error("the filter script would be {size} bytes, more than {limit}")]
    TooLarge {
        /// Size the script would have.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// The vacation reply is invalid; nothing was written.
    #[error("{} vacation reply problem(s), the first: {}", .0.len(), .0.first().map_or(String::new(), VacationIssue::message))]
    InvalidVacation(Vec<VacationIssue>),
}

impl From<WriteError> for crate::Error {
    fn from(err: WriteError) -> Self {
        match err {
            WriteError::Invalid(problems) => crate::Error::invalid_config(
                "filters.rules",
                problems
                    .first()
                    .map_or_else(String::new, |p| p.problem.to_string()),
            ),
            would @ WriteError::WouldExpand { .. } => crate::Error::Refused(would.to_string()),
            WriteError::InvalidVacation(issues) => crate::Error::invalid_config(
                "vacation",
                issues
                    .first()
                    .map_or_else(String::new, VacationIssue::message),
            ),
            // Its own field, so a client can tell it from too many rules.
            large @ WriteError::TooLarge { .. } => crate::Error::InvalidConfig {
                field: SCRIPT_FIELD,
                reason: large.to_string(),
            },
            other => crate::Error::TooMany(other.to_string()),
        }
    }
}

/// The field of the error for rules whose script would be larger than
/// [`MAX_SCRIPT_BYTES`] (see [`crate::MailError::field`]): its code is
/// [`crate::ErrorCode::TooLarge`].
pub const SCRIPT_FIELD: &str = "filters.script";

/// The `require` name of the Unicode case-insensitive comparator (RFC 5051).
pub const UNICODE_CASEMAP: &str = "comparator-i;unicode-casemap";

/// How the script is written, from what the server supports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// Compare text with `:comparator "i;unicode-casemap"` (RFC 5051), so
    /// that `Ü` matches `ü`. Without it Sieve's default `i;ascii-casemap`
    /// ignores case for ASCII letters only.
    pub unicode_casemap: bool,
}

impl WriteOptions {
    /// The best options for a server announcing `extensions` (its `SIEVE`
    /// capability): the Unicode comparator when it lists
    /// [`UNICODE_CASEMAP`].
    pub fn for_server<S: AsRef<str>>(extensions: &[S]) -> Self {
        Self {
            unicode_casemap: extensions
                .iter()
                .any(|e| e.as_ref().eq_ignore_ascii_case(UNICODE_CASEMAP)),
        }
    }
}

/// WeMailIt's rules as a part of a script: what a script needs to `require`
/// and the marked block of rules (from [`SECTION_BEGIN`] to [`SECTION_END`],
/// ending in CRLF).
///
/// [`write_script`] builds a whole script from it. It is also the piece a
/// future merge into a script made elsewhere would insert (see
/// [`super::reader::Elsewhere`]); no such merge exists yet.
///
/// # Precondition for inserting it into another script
///
/// The section's strings hold user text verbatim. In a script that requires
/// `variables` (RFC 5229) or `encoded-character` (RFC 5228 2.4.2.4), `${…}`
/// in a string is expanded, so a value such as `${hex:22}` would no longer
/// mean what was typed. Call [`SieveSection::check_host_requires`] with the
/// host script's `require` list before inserting; WeMailIt's own scripts
/// never require either extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SieveSection {
    /// Extensions for the `require` line, e.g. `["fileinto", "imap4flags"]`.
    pub requires: Vec<&'static str>,
    /// The marked block.
    pub body: String,
    /// Some user text in the rules contains `${`.
    expansion_text: bool,
}

/// Extensions under which `${…}` in a string is expanded.
const EXPANDING_EXTENSIONS: [&str; 2] = ["variables", "encoded-character"];

impl SieveSection {
    /// Checks the precondition above for a host script requiring
    /// `host_requires`.
    ///
    /// # Errors
    ///
    /// [`WriteError::WouldExpand`] when the host requires `variables` or
    /// `encoded-character` and some user text in the rules contains `${`.
    pub fn check_host_requires<S: AsRef<str>>(
        &self,
        host_requires: &[S],
    ) -> Result<(), WriteError> {
        if !self.expansion_text {
            return Ok(());
        }
        for required in host_requires {
            let required = required.as_ref();
            if EXPANDING_EXTENSIONS
                .iter()
                .any(|e| required.eq_ignore_ascii_case(e))
            {
                return Err(WriteError::WouldExpand {
                    extension: required.to_ascii_lowercase(),
                });
            }
        }
        Ok(())
    }
}

/// Whether any text of `rules` that reaches a Sieve string contains `${`.
fn has_expansion_text(rules: &[Rule]) -> bool {
    let texts = rules.iter().flat_map(|rule| {
        let conditions = rule.conditions.iter().flat_map(|c| match c {
            Condition::From { value, .. }
            | Condition::ToOrCc { value, .. }
            | Condition::Subject { value, .. } => vec![value.as_str()],
            Condition::Header { header, value, .. } => vec![header.as_str(), value.as_str()],
            Condition::Size { .. } | Condition::HasAttachment => Vec::new(),
        });
        let actions = rule.actions.iter().filter_map(|a| match a {
            Action::MoveTo { folder }
            | Action::CopyTo { folder }
            | Action::MoveToTrash { folder } => Some(folder.as_str()),
            Action::ForwardTo { address } => Some(address.as_str()),
            Action::MarkRead | Action::Flag => None,
        });
        conditions.chain(actions).collect::<Vec<_>>()
    });
    texts.into_iter().any(|t| t.contains("${"))
}

/// More forwarding rules than the server carries out for one message.
///
/// Not a write error: rules that forward rarely match the same message. But
/// when one message matches more `redirect`s than the server's
/// `MAXREDIRECTS`, Pigeonhole fails the script at run time and cancels
/// **all** its actions for that message (it is then kept in Inbox, nothing
/// is filed or forwarded), so the page should say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ForwardLimitWarning {
    /// Enabled rules that forward.
    pub forwarding_rules: usize,
    /// The server's `MAXREDIRECTS`.
    pub max_redirects: u32,
}

/// A [`ForwardLimitWarning`] when the enabled forwarding rules outnumber the
/// server's `max_redirects` (from
/// [`Capabilities::max_redirects`](crate::managesieve::Capabilities::max_redirects));
/// `None` when they do not or the server announces no limit.
pub fn forward_limit_warning(
    rules: &[Rule],
    max_redirects: Option<u32>,
) -> Option<ForwardLimitWarning> {
    let max_redirects = max_redirects?;
    let forwarding_rules = rules
        .iter()
        .filter(|r| r.enabled && r.forwards_to().is_some())
        .count();
    (u64::try_from(forwarding_rules).unwrap_or(u64::MAX) > u64::from(max_redirects)).then_some(
        ForwardLimitWarning {
            forwarding_rules,
            max_redirects,
        },
    )
}

/// Checks every rule. Folder existence is not checked here (it needs the
/// account's folder list): use [`Rule::folders`].
///
/// # Errors
///
/// Every problem found, in rule and field order.
pub fn validate_rules(rules: &[Rule]) -> Result<(), Vec<RuleProblem>> {
    let mut problems = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for (index, rule) in rules.iter().enumerate() {
        let mut add = |field, problem| {
            problems.push(RuleProblem {
                rule: index,
                field,
                problem,
            });
        };
        if !valid_id(&rule.id) {
            add(RuleField::Id, Problem::BadId);
        } else if !ids.insert(rule.id.as_str()) {
            add(RuleField::Id, Problem::DuplicateId);
        }
        if let Err(p) = check_text(&rule.name, MAX_NAME_CHARS, Count::Chars) {
            add(RuleField::Name, p);
        }
        if rule.conditions.is_empty() {
            add(RuleField::Conditions, Problem::NoConditions);
        } else if rule.conditions.len() > MAX_CONDITIONS {
            add(RuleField::Conditions, Problem::TooManyConditions);
        }
        if rule.actions.len() > MAX_ACTIONS {
            add(RuleField::Actions, Problem::TooManyActions);
        }
        for (i, condition) in rule.conditions.iter().enumerate() {
            if let Err(p) = check_condition(condition) {
                add(RuleField::Condition(i), p);
            }
        }
        if rule.actions.is_empty() {
            add(RuleField::Actions, Problem::NoActions);
        }
        let moves = rule
            .actions
            .iter()
            .filter(|a| matches!(a, Action::MoveTo { .. }))
            .count();
        let trash = rule
            .actions
            .iter()
            .filter(|a| matches!(a, Action::MoveToTrash { .. }))
            .count();
        let forwards = rule
            .actions
            .iter()
            .filter(|a| matches!(a, Action::ForwardTo { .. }))
            .count();
        for (i, action) in rule.actions.iter().enumerate() {
            let problem = match action {
                Action::MoveTo { folder } => check_folder(folder).err().or(if moves > 1 {
                    Some(Problem::TwoMoves)
                } else if trash > 0 {
                    Some(Problem::MoveAndTrash)
                } else {
                    None
                }),
                Action::MoveToTrash { folder } => check_folder(folder)
                    .err()
                    .or((trash > 1).then_some(Problem::TwoMoves)),
                Action::CopyTo { folder } => check_folder(folder).err(),
                Action::ForwardTo { address } => check_address(address)
                    .err()
                    .or((forwards > 1).then_some(Problem::TwoForwards)),
                Action::MarkRead | Action::Flag => None,
            };
            if let Some(p) = problem {
                add(RuleField::Action(i), p);
            }
        }
    }
    if let Err(more) = forward_problems(rules, None) {
        problems.extend(more);
        problems.sort_by_key(|p| p.rule);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Checks the number of enabled forwarding rules: at most [`MAX_FORWARDS`],
/// or `max_redirects` (the server's `MAXREDIRECTS`) when that is smaller.
/// [`validate_rules`] checks [`MAX_FORWARDS`] alone; a save checks again
/// with the server's limit once it is known.
///
/// # Errors
///
/// [`Problem::TooManyForwards`] on the Forward To of each enabled rule past
/// the limit, in rule order.
pub fn forward_problems(
    rules: &[Rule],
    max_redirects: Option<u32>,
) -> Result<(), Vec<RuleProblem>> {
    let limit = max_redirects
        .and_then(|m| usize::try_from(m).ok())
        .map_or(MAX_FORWARDS, |m| m.min(MAX_FORWARDS));
    let mut seen = 0usize;
    let mut problems = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if !rule.enabled {
            continue;
        }
        let Some(action) = rule
            .actions
            .iter()
            .position(|a| matches!(a, Action::ForwardTo { .. }))
        else {
            continue;
        };
        seen += 1;
        if seen > limit {
            problems.push(RuleProblem {
                rule: index,
                field: RuleField::Action(action),
                problem: Problem::TooManyForwards,
            });
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Writes the whole script with the default [`WriteOptions`] (ASCII-only
/// case-insensitivity); see [`write_script_with`].
///
/// # Errors
///
/// As [`write_script_with`].
pub fn write_script(rules: &[Rule]) -> Result<String, WriteError> {
    write_script_with(rules, WriteOptions::default())
}

/// Writes the whole script: the format header, the `require` line and the
/// marked section. The same rules and options always give the same bytes
/// (the reader depends on it). Lines end in CRLF.
///
/// Within one [`FORMAT_VERSION`], the output for rules that were valid
/// before must never change, and validation may only get looser: the
/// reader accepts a script only if writing its rules again reproduces it.
///
/// # Errors
///
/// [`WriteError`] when a rule is invalid ([`validate_rules`]), there are too
/// many, or the script would be too large. Nothing is written then.
pub fn write_script_with(rules: &[Rule], options: WriteOptions) -> Result<String, WriteError> {
    write_script_full(rules, None, options)
}

/// Writes the whole script with the rules and, when given, the vacation
/// reply (first in the section). Without a vacation the output is exactly
/// [`write_script_with`]'s (format [`FORMAT_VERSION`]); with one, the
/// header says format [`VACATION_FORMAT`](super::vacation::VACATION_FORMAT).
///
/// # Errors
///
/// As [`write_script_with`], and [`WriteError::InvalidVacation`] when the
/// vacation is invalid ([`validate_vacation`](super::vacation::validate_vacation)).
pub fn write_script_full(
    rules: &[Rule],
    vacation: Option<&Vacation>,
    options: WriteOptions,
) -> Result<String, WriteError> {
    write_script_guarded(rules, vacation, options, Guards::Current)
}

/// [`write_script_full`] with the vacation's never-answer tests in the shape
/// `guards` (the reader also tries [`Guards::Legacy`]).
pub(crate) fn write_script_guarded(
    rules: &[Rule],
    vacation: Option<&Vacation>,
    options: WriteOptions,
    guards: Guards,
) -> Result<String, WriteError> {
    let section = write_section_guarded(rules, vacation, options, guards)?;
    let version = if vacation.is_some() {
        super::vacation::VACATION_FORMAT
    } else {
        FORMAT_VERSION
    };
    let mut out = String::with_capacity(section.body.len() + 200);
    out.push_str(&header_line(version));
    out.push_str(CRLF);
    if !section.requires.is_empty() {
        out.push_str(&require_line(&section.requires));
        out.push_str(CRLF);
    }
    out.push_str(CRLF);
    out.push_str(&section.body);
    if out.len() > MAX_SCRIPT_BYTES {
        return Err(WriteError::TooLarge {
            size: out.len(),
            limit: MAX_SCRIPT_BYTES,
        });
    }
    Ok(out)
}

/// [`write_section_with`] with the default [`WriteOptions`].
///
/// # Errors
///
/// As [`write_script_with`].
pub fn write_section(rules: &[Rule]) -> Result<SieveSection, WriteError> {
    write_section_with(rules, WriteOptions::default())
}

/// Writes only the marked section and lists what it needs to `require`.
/// Read the precondition on [`SieveSection`] before inserting it anywhere
/// but a WeMailIt script.
///
/// # Errors
///
/// As [`write_script_with`].
pub fn write_section_with(
    rules: &[Rule],
    options: WriteOptions,
) -> Result<SieveSection, WriteError> {
    write_section_full(rules, None, options)
}

/// [`write_section_with`] with the vacation reply, when given, as the
/// section's first block.
///
/// # Errors
///
/// As [`write_script_full`].
pub fn write_section_full(
    rules: &[Rule],
    vacation: Option<&Vacation>,
    options: WriteOptions,
) -> Result<SieveSection, WriteError> {
    write_section_guarded(rules, vacation, options, Guards::Current)
}

fn write_section_guarded(
    rules: &[Rule],
    vacation: Option<&Vacation>,
    options: WriteOptions,
    guards: Guards,
) -> Result<SieveSection, WriteError> {
    if rules.len() > MAX_RULES {
        return Err(WriteError::TooManyRules);
    }
    validate_rules(rules).map_err(WriteError::Invalid)?;
    if let Some(v) = vacation {
        validate_vacation(v).map_err(WriteError::InvalidVacation)?;
    }
    let mut body = String::new();
    body.push_str(SECTION_BEGIN);
    body.push_str(CRLF);
    if let Some(v) = vacation {
        write_vacation(&mut body, v, guards).ok_or(WriteError::InvalidVacation(Vec::new()))?;
        if !rules.is_empty() {
            body.push_str(CRLF);
        }
    }
    for (i, rule) in rules.iter().enumerate() {
        if i > 0 {
            body.push_str(CRLF);
        }
        write_rule(&mut body, rule, options)?;
        if body.len() > MAX_SCRIPT_BYTES {
            return Err(WriteError::TooLarge {
                size: body.len(),
                limit: MAX_SCRIPT_BYTES,
            });
        }
    }
    body.push_str(SECTION_END);
    body.push_str(CRLF);
    if body.len() > MAX_SCRIPT_BYTES {
        return Err(WriteError::TooLarge {
            size: body.len(),
            limit: MAX_SCRIPT_BYTES,
        });
    }
    let mut requires = vacation.map_or_else(Vec::new, vacation_requires);
    for r in required_extensions(rules) {
        if !requires.contains(&r) {
            requires.push(r);
        }
    }
    if options.unicode_casemap && rules.iter().any(|r| r.conditions.iter().any(is_text_test)) {
        requires.push(UNICODE_CASEMAP);
    }
    Ok(SieveSection {
        requires,
        body,
        expansion_text: has_expansion_text(rules) || vacation.is_some_and(vacation_expansion),
    })
}

/// Whether the condition compares text (and so takes a comparator).
fn is_text_test(condition: &Condition) -> bool {
    matches!(
        condition,
        Condition::From { .. }
            | Condition::ToOrCc { .. }
            | Condition::Subject { .. }
            | Condition::Header { .. }
    )
}

/// The first line of every script WeMailIt writes.
pub(crate) fn header_line(version: u32) -> String {
    format!(
        "{}{version}. Edit these rules in WeMailIt.",
        super::HEADER_PREFIX
    )
}

fn require_line(requires: &[&str]) -> String {
    let list: Vec<String> = requires.iter().map(|r| quoted(r)).collect();
    format!("require [{}]; # wemailit:require", list.join(", "))
}

fn write_rule(out: &mut String, rule: &Rule, options: WriteOptions) -> Result<(), WriteError> {
    // The rule as JSON on one comment line. serde_json escapes every control
    // character, so the line cannot break.
    let json = serde_json::to_string(rule).map_err(|_| WriteError::Invalid(Vec::new()))?;
    debug_assert!(!json.contains(['\r', '\n']));
    out.push_str(RULE_PREFIX);
    out.push_str(&json);
    out.push_str(CRLF);

    let tests: Vec<String> = rule.conditions.iter().map(|c| test(c, options)).collect();
    let mut cond = if tests.len() == 1 {
        tests[0].clone()
    } else {
        let joiner = format!(",{CRLF}    ");
        let word = match rule.match_kind {
            MatchKind::All => "allof",
            MatchKind::Any => "anyof",
        };
        format!("{word} ({})", tests.join(&joiner))
    };
    if !rule.enabled {
        cond = format!("allof (false, {cond})");
    }
    let _ = write!(out, "if {cond} {{{CRLF}");

    let mut flags = Vec::new();
    for action in &rule.actions {
        match action {
            Action::MarkRead => flags.push(quoted("\\Seen")),
            Action::Flag => flags.push(quoted("\\Flagged")),
            _ => {}
        }
    }
    // Flags first, so the message is filed with them; then copies, the
    // forward, the move; stop last.
    if !flags.is_empty() {
        let list = if flags.len() == 1 {
            flags[0].clone()
        } else {
            format!("[{}]", flags.join(", "))
        };
        let _ = write!(out, "  addflag {list};{CRLF}");
    }
    for action in &rule.actions {
        if let Action::CopyTo { folder } = action {
            let _ = write!(out, "  fileinto :copy {};{CRLF}", quoted(folder));
        }
    }
    for action in &rule.actions {
        if let Action::ForwardTo { address } = action {
            let _ = write!(out, "  redirect :copy {};{CRLF}", quoted(address));
        }
    }
    for action in &rule.actions {
        if let Action::MoveTo { folder } | Action::MoveToTrash { folder } = action {
            let _ = write!(out, "  fileinto {};{CRLF}", quoted(folder));
        }
    }
    if rule.stop {
        let _ = write!(out, "  stop;{CRLF}");
    }
    let _ = write!(out, "}}{CRLF}");
    Ok(())
}

/// The Sieve test for one condition.
fn test(condition: &Condition, options: WriteOptions) -> String {
    let comparator = if options.unicode_casemap {
        ":comparator \"i;unicode-casemap\" "
    } else {
        ""
    };
    match condition {
        Condition::From { op, value } => {
            let (tag, key) = match_args(*op, value);
            format!("address :all {comparator}{tag} \"from\" {key}")
        }
        Condition::ToOrCc { op, value } => {
            let (tag, key) = match_args(*op, value);
            format!("address :all {comparator}{tag} [\"to\", \"cc\"] {key}")
        }
        Condition::Subject { op, value } => {
            let (tag, key) = match_args(*op, value);
            format!("header {comparator}{tag} \"subject\" {key}")
        }
        Condition::Header { header, op, value } => {
            let (tag, key) = match_args(*op, value);
            format!("header {comparator}{tag} {} {key}", quoted(header))
        }
        Condition::Size { op, amount, unit } => {
            let op = match op {
                SizeOp::LargerThan => ":over",
                SizeOp::SmallerThan => ":under",
            };
            let unit = match unit {
                SizeUnit::Kb => 'K',
                SizeUnit::Mb => 'M',
            };
            format!("size {op} {amount}{unit}")
        }
        // RFC 5703: any part with a `filename` parameter on its
        // Content-Disposition, or a `name` parameter on its Content-Type
        // (older mailers name files only there). Written from the RFC; not
        // yet tried on Pigeonhole.
        Condition::HasAttachment => concat!(
            "anyof (header :mime :anychild :param \"filename\" :matches ",
            "\"Content-Disposition\" \"*\", ",
            "header :mime :anychild :param \"name\" :matches \"Content-Type\" \"*\")"
        )
        .to_owned(),
    }
}

/// The match type tag and the quoted key for a text condition.
fn match_args(op: TextOp, value: &str) -> (&'static str, String) {
    match op {
        TextOp::Contains => (":contains", quoted(value)),
        TextOp::Is => (":is", quoted(value)),
        TextOp::BeginsWith => (":matches", quoted(&format!("{}*", wildcard_literal(value)))),
        TextOp::EndsWith => (":matches", quoted(&format!("*{}", wildcard_literal(value)))),
        TextOp::MatchesPattern => (":matches", quoted(value)),
    }
}

/// A Sieve quoted string (RFC 5228 2.4.2): `"` and `\` escaped with `\`.
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Text for a `:matches` pattern that matches itself literally: `*`, `?` and
/// `\` escaped with `\` (RFC 5228 2.7.1). Quoting comes after.
pub(crate) fn wildcard_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Clone, Copy)]
enum Count {
    Chars,
    Bytes,
}

/// Non-blank, no control characters, within `max`.
fn check_text(text: &str, max: usize, count: Count) -> Result<(), Problem> {
    if text.chars().any(char::is_control) {
        return Err(Problem::ControlCharacter);
    }
    if text.trim().is_empty() {
        return Err(Problem::EmptyName);
    }
    let len = match count {
        Count::Chars => text.chars().count(),
        Count::Bytes => text.len(),
    };
    if len > max {
        return Err(Problem::TooLong);
    }
    Ok(())
}

fn check_value(value: &str) -> Result<(), Problem> {
    check_text(value, MAX_VALUE_BYTES, Count::Bytes).map_err(|p| match p {
        Problem::EmptyName => Problem::EmptyValue,
        other => other,
    })
}

fn check_condition(condition: &Condition) -> Result<(), Problem> {
    match condition {
        Condition::From { value, .. }
        | Condition::ToOrCc { value, .. }
        | Condition::Subject { value, .. } => check_value(value),
        Condition::Header { header, value, .. } => {
            if header.is_empty()
                || header.len() > MAX_HEADER_NAME_BYTES
                || !header
                    .bytes()
                    .all(|b| (b'!'..=b'~').contains(&b) && b != b':')
            {
                return Err(Problem::BadHeaderName);
            }
            check_value(value)
        }
        Condition::Size { amount, .. } => {
            if (1..=999_999).contains(amount) {
                Ok(())
            } else {
                Err(Problem::BadSize)
            }
        }
        Condition::HasAttachment => Ok(()),
    }
}

fn check_folder(folder: &str) -> Result<(), Problem> {
    check_text(folder, MAX_FOLDER_BYTES, Count::Bytes).map_err(|p| match p {
        Problem::EmptyName => Problem::NoFolder,
        other => other,
    })?;
    // A raw IMAP path such as `Entw&APw-rfe` decodes to something else: Sieve
    // wants the decoded UTF-8 name (`Entwürfe`). Only flagged when decoding
    // yields non-ASCII text, so `R&D` and `Tom&-Jerry`-like names pass.
    if folder.is_ascii() {
        let decoded = crate::imap::utf7::decode(folder);
        if decoded != folder && !decoded.is_ascii() {
            return Err(Problem::EncodedFolder);
        }
    }
    Ok(())
}

fn check_address(address: &str) -> Result<(), Problem> {
    if address.chars().any(char::is_control) {
        return Err(Problem::ControlCharacter);
    }
    if address.len() > MAX_ADDRESS_BYTES {
        return Err(Problem::TooLong);
    }
    // Strict on purpose, so nothing invisible (zero-width, bidi controls)
    // or ambiguous can hide in a forwarding address: an ASCII dot-atom local
    // part (RFC 5322 atext) and a host name of letters, digits and hyphens
    // with at least one dot. International domains must be given in their
    // ASCII (`xn--`) form.
    let Some((local, domain)) = address.split_once('@') else {
        return Err(Problem::BadAddress);
    };
    let atext = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b);
    let local_ok = !local.is_empty()
        && local
            .split('.')
            .all(|atom| !atom.is_empty() && atom.bytes().all(atext));
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    if local_ok && domain_ok {
        Ok(())
    } else {
        Err(Problem::BadAddress)
    }
}
