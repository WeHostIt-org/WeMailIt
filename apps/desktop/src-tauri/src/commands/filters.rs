//! Filters (Settings → Filters): `mail_filters`, `mail_save_filters` and
//! `mail_apply_filter`, an account's filter rules kept on its mail server
//! ([`wemailit_core::filters`]) and Apply To Mail Already Here
//! ([`wemailit_core::filter_apply`]). The server's `GET` and
//! `PUT /mail/accounts/{accountId}/filters` and
//! `POST /mail/accounts/{accountId}/filters/apply`
//! (`crates/wemailit-server/src/api/filters.rs`), with the same wire shapes,
//! validation and error mapping.
//!
//! Every read or save counts towards the `filters` window (30 a minute, the
//! server's `mail_filters`), every apply request towards `filter_apply` (20 a
//! minute, the server's `mail_filter_apply`), before the account is looked
//! at. Applying (not counting) also takes one of the mail action slots.
//!
//! # Validation
//!
//! A `version` of 1 to [`MAX_VERSION_CHARS`] characters, at most
//! [`MAX_RULES`] rules, arguments of at most [`MAX_FILTERS_ARGS_BYTES`], and
//! every rule as [`sieve::validate_rules`] checks it: `422 validation_failed`
//! with one field error per problem (`rules[2].conditions[0]`, code like
//! `bad_address`), before anything is connected to. Nothing in a rule is ever
//! echoed in an error.
//!
//! # The mail server's text
//!
//! Never returned or logged: refusals are outcomes and codes, errors of the
//! filter service are `filter_service_failed` with WeMailIt's wording.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::filters::{
    FilterContent, FilterSet, Filters, FiltersSave, FiltersState, SaveOutcome, MAX_VERSION_CHARS,
};
use wemailit_core::sieve::{self, Elsewhere, RuleField};
use wemailit_core::{AccountId, ErrorCode as MailCode, MailError};

use super::error::{mail_error, CommandError, ErrorCode, FieldError};
use super::mail::{id, MailHost};
use super::wire::AccountArgs;

/// Most rules in one list ([`wemailit_core::sieve::MAX_RULES`]).
pub const MAX_RULES: usize = sieve::MAX_RULES;

/// Largest arguments of `mail_save_filters`, in bytes of JSON: the server's
/// body limit (the largest script WeMailIt writes, twice).
pub const MAX_FILTERS_ARGS_BYTES: usize = 2 * sieve::MAX_SCRIPT_BYTES;

/// Most field errors in one answer (the server's).
const MAX_PROBLEMS: usize = 200;

// ---------------------------------------------------------------------------
// Rules on the wire (the engine's `sieve::Rule`, field for field)
// ---------------------------------------------------------------------------

/// `FilterMatch`: whether all conditions or any one of them must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterMatch {
    /// Every condition must match.
    All,
    /// One condition is enough.
    Any,
}

/// `FilterTextOp`: how a text condition compares (ignoring case).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterTextOp {
    /// Contains the text.
    Contains,
    /// Is exactly the text.
    Is,
    /// Begins with the text.
    BeginsWith,
    /// Ends with the text.
    EndsWith,
    /// Matches the text as a pattern: `*` any text, `?` one character.
    MatchesPattern,
}

/// `FilterSizeOp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterSizeOp {
    /// Is Larger Than.
    LargerThan,
    /// Is Smaller Than.
    SmallerThan,
}

/// `FilterSizeUnit`: KB (1024 bytes) or MB (1024² bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterSizeUnit {
    /// Kilobytes.
    Kb,
    /// Megabytes.
    Mb,
}

/// `FilterCondition`: what a condition checks (tagged by `field`).
///
/// The kinds without fields are empty struct variants, not unit variants:
/// serde ignores unknown fields next to the tag of a unit variant even with
/// `deny_unknown_fields`, so `{"field":"has_attachment","value":"x"}` would
/// be read. On the wire they are the tag alone, as on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case", deny_unknown_fields)]
pub enum FilterCondition {
    /// The sender's address.
    From {
        /// How the text is compared.
        op: FilterTextOp,
        /// What to look for.
        value: String,
    },
    /// Any address in To or Cc.
    ToOrCc {
        /// How the text is compared.
        op: FilterTextOp,
        /// What to look for.
        value: String,
    },
    /// The subject.
    Subject {
        /// How the text is compared.
        op: FilterTextOp,
        /// What to look for.
        value: String,
    },
    /// Another header, such as `List-Id`.
    Header {
        /// The header's name.
        header: String,
        /// How the text is compared.
        op: FilterTextOp,
        /// What to look for.
        value: String,
    },
    /// The message size.
    Size {
        /// Larger or smaller.
        op: FilterSizeOp,
        /// A whole number from 1 to 999 999.
        amount: u32,
        /// KB or MB.
        unit: FilterSizeUnit,
    },
    /// Has An Attachment.
    HasAttachment {},
}

/// `FilterAction`: what a rule does with a matching message (tagged by
/// `action`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FilterAction {
    /// Move To Folder.
    MoveTo {
        /// The folder's full name as in the folder list.
        folder: String,
    },
    /// Copy To Folder.
    CopyTo {
        /// The folder's full name as in the folder list.
        folder: String,
    },
    /// Mark Read.
    MarkRead {},
    /// Flag.
    Flag {},
    /// Delete: move to the account's Trash folder.
    MoveToTrash {
        /// The Trash folder's full name.
        folder: String,
    },
    /// Forward To one address, always keeping a copy here.
    ForwardTo {
        /// One full address.
        address: String,
    },
}

/// `FilterRule`: one filter rule. Rules run in list order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterRule {
    /// Stable id, unique in the list (the client makes it).
    pub id: String,
    /// The name shown in the list.
    pub name: String,
    /// Off rules stay in the list but never act.
    pub enabled: bool,
    /// All or any of the conditions.
    #[serde(rename = "match")]
    pub match_kind: FilterMatch,
    /// At least one.
    pub conditions: Vec<FilterCondition>,
    /// At least one.
    pub actions: Vec<FilterAction>,
    /// Stop Processing More Rules.
    pub stop: bool,
}

fn text_op(op: FilterTextOp) -> sieve::TextOp {
    match op {
        FilterTextOp::Contains => sieve::TextOp::Contains,
        FilterTextOp::Is => sieve::TextOp::Is,
        FilterTextOp::BeginsWith => sieve::TextOp::BeginsWith,
        FilterTextOp::EndsWith => sieve::TextOp::EndsWith,
        FilterTextOp::MatchesPattern => sieve::TextOp::MatchesPattern,
    }
}

fn text_op_view(op: sieve::TextOp) -> FilterTextOp {
    match op {
        sieve::TextOp::Contains => FilterTextOp::Contains,
        sieve::TextOp::Is => FilterTextOp::Is,
        sieve::TextOp::BeginsWith => FilterTextOp::BeginsWith,
        sieve::TextOp::EndsWith => FilterTextOp::EndsWith,
        sieve::TextOp::MatchesPattern => FilterTextOp::MatchesPattern,
    }
}

impl From<FilterCondition> for sieve::Condition {
    fn from(c: FilterCondition) -> Self {
        match c {
            FilterCondition::From { op, value } => Self::From {
                op: text_op(op),
                value,
            },
            FilterCondition::ToOrCc { op, value } => Self::ToOrCc {
                op: text_op(op),
                value,
            },
            FilterCondition::Subject { op, value } => Self::Subject {
                op: text_op(op),
                value,
            },
            FilterCondition::Header { header, op, value } => Self::Header {
                header,
                op: text_op(op),
                value,
            },
            FilterCondition::Size { op, amount, unit } => Self::Size {
                op: match op {
                    FilterSizeOp::LargerThan => sieve::SizeOp::LargerThan,
                    FilterSizeOp::SmallerThan => sieve::SizeOp::SmallerThan,
                },
                amount,
                unit: match unit {
                    FilterSizeUnit::Kb => sieve::SizeUnit::Kb,
                    FilterSizeUnit::Mb => sieve::SizeUnit::Mb,
                },
            },
            FilterCondition::HasAttachment {} => Self::HasAttachment,
        }
    }
}

impl From<sieve::Condition> for FilterCondition {
    fn from(c: sieve::Condition) -> Self {
        match c {
            sieve::Condition::From { op, value } => Self::From {
                op: text_op_view(op),
                value,
            },
            sieve::Condition::ToOrCc { op, value } => Self::ToOrCc {
                op: text_op_view(op),
                value,
            },
            sieve::Condition::Subject { op, value } => Self::Subject {
                op: text_op_view(op),
                value,
            },
            sieve::Condition::Header { header, op, value } => Self::Header {
                header,
                op: text_op_view(op),
                value,
            },
            sieve::Condition::Size { op, amount, unit } => Self::Size {
                op: match op {
                    sieve::SizeOp::LargerThan => FilterSizeOp::LargerThan,
                    sieve::SizeOp::SmallerThan => FilterSizeOp::SmallerThan,
                },
                amount,
                unit: match unit {
                    sieve::SizeUnit::Kb => FilterSizeUnit::Kb,
                    sieve::SizeUnit::Mb => FilterSizeUnit::Mb,
                },
            },
            sieve::Condition::HasAttachment => Self::HasAttachment {},
        }
    }
}

impl From<FilterAction> for sieve::Action {
    fn from(a: FilterAction) -> Self {
        match a {
            FilterAction::MoveTo { folder } => Self::MoveTo { folder },
            FilterAction::CopyTo { folder } => Self::CopyTo { folder },
            FilterAction::MarkRead {} => Self::MarkRead,
            FilterAction::Flag {} => Self::Flag,
            FilterAction::MoveToTrash { folder } => Self::MoveToTrash { folder },
            FilterAction::ForwardTo { address } => Self::ForwardTo { address },
        }
    }
}

impl From<sieve::Action> for FilterAction {
    fn from(a: sieve::Action) -> Self {
        match a {
            sieve::Action::MoveTo { folder } => Self::MoveTo { folder },
            sieve::Action::CopyTo { folder } => Self::CopyTo { folder },
            sieve::Action::MarkRead => Self::MarkRead {},
            sieve::Action::Flag => Self::Flag {},
            sieve::Action::MoveToTrash { folder } => Self::MoveToTrash { folder },
            sieve::Action::ForwardTo { address } => Self::ForwardTo { address },
        }
    }
}

impl From<FilterRule> for sieve::Rule {
    fn from(r: FilterRule) -> Self {
        Self {
            id: r.id,
            name: r.name,
            enabled: r.enabled,
            match_kind: match r.match_kind {
                FilterMatch::All => sieve::MatchKind::All,
                FilterMatch::Any => sieve::MatchKind::Any,
            },
            conditions: r.conditions.into_iter().map(Into::into).collect(),
            actions: r.actions.into_iter().map(Into::into).collect(),
            stop: r.stop,
        }
    }
}

impl From<sieve::Rule> for FilterRule {
    fn from(r: sieve::Rule) -> Self {
        Self {
            id: r.id,
            name: r.name,
            enabled: r.enabled,
            match_kind: match r.match_kind {
                sieve::MatchKind::All => FilterMatch::All,
                sieve::MatchKind::Any => FilterMatch::Any,
            },
            conditions: r.conditions.into_iter().map(Into::into).collect(),
            actions: r.actions.into_iter().map(Into::into).collect(),
            stop: r.stop,
        }
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// `FiltersStatus`: whether the account's filters could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FiltersStatus {
    /// Read: see the other fields.
    Ready,
    /// The mail server has no filter service WeMailIt can use.
    Unavailable,
    /// The filter service refused the account's password although mail works
    /// with it.
    SignInRefused,
}

/// `ElsewhereReason`: why a script cannot be edited in WeMailIt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ElsewhereReason {
    /// Larger than WeMailIt ever writes.
    TooLarge,
    /// Not UTF-8 text.
    NotUtf8,
    /// Made by another program or by hand.
    NotWemailit,
    /// A WeMailIt script in an older format.
    OlderFormat,
    /// A WeMailIt script in a newer format.
    NewerFormat,
    /// WeMailIt's script, changed by hand or by another program.
    Changed,
}

/// `FilterScriptView`: one script on the mail server.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterScriptView {
    /// Its name.
    pub name: String,
    /// Whether it is the one that runs.
    pub active: bool,
}

/// `MadeElsewhereView`: the active script, made elsewhere, read-only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeElsewhereView {
    /// The script's name.
    pub script_name: String,
    /// Why WeMailIt cannot edit it.
    pub reason: ElsewhereReason,
    /// For `older_format` and `newer_format`: the format's number.
    pub format_version: Option<u32>,
    /// The script's text; `null` when too large.
    pub text: Option<String>,
    /// Some line outside a comment uses `redirect`.
    pub forwards_mail: bool,
}

/// `ForwardLimitView`: more enabled forwarding rules than the mail server
/// carries out for one message.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardLimitView {
    /// Enabled rules that forward.
    pub forwarding_rules: u32,
    /// The server's limit for one message (`MAXREDIRECTS`).
    pub max_redirects: u32,
}

/// `FilterLimitsView`: the limits a rule must keep.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterLimitsView {
    /// Most rules.
    pub max_rules: u32,
    /// Longest rule name, in characters.
    pub max_name_chars: u32,
    /// Longest text to look for, in bytes (UTF-8).
    pub max_value_bytes: u32,
    /// Longest header name, in bytes.
    pub max_header_name_bytes: u32,
    /// Longest folder name, in bytes (UTF-8).
    pub max_folder_bytes: u32,
    /// Longest forward address, in bytes.
    pub max_address_bytes: u32,
}

impl FilterLimitsView {
    /// The engine's limits.
    pub fn current() -> Self {
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        Self {
            max_rules: n(sieve::MAX_RULES),
            max_name_chars: n(sieve::MAX_NAME_CHARS),
            max_value_bytes: n(sieve::MAX_VALUE_BYTES),
            max_header_name_bytes: n(sieve::MAX_HEADER_NAME_BYTES),
            max_folder_bytes: n(sieve::MAX_FOLDER_BYTES),
            max_address_bytes: n(sieve::MAX_ADDRESS_BYTES),
        }
    }
}

/// `FiltersView`: an account's filters.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiltersView {
    /// The account.
    pub account_id: String,
    /// The host the filters are kept on: the account's filter server
    /// setting (Server Settings), else its IMAP host.
    pub host: String,
    /// The filter service's port: the setting's, else 4190.
    pub port: u16,
    /// Whether the account names its own filter server.
    pub custom_server: bool,
    /// Whether they could be read.
    pub status: FiltersStatus,
    /// `ready`: the version to send back when saving (opaque).
    pub version: Option<String>,
    /// The rules can be edited.
    pub editable: bool,
    /// The rules, in order (empty unless `editable`).
    pub rules: Vec<FilterRule>,
    /// Show Sieve Code: each rule's part of the stored script, as text (same
    /// order as `rules`; empty when not found).
    pub code: Vec<String>,
    /// The active script when it was made elsewhere: read-only.
    pub made_elsewhere: Option<MadeElsewhereView>,
    /// The scripts on the mail server.
    pub scripts: Vec<FilterScriptView>,
    /// The server can check for attachments (Sieve `mime`).
    pub attachments: bool,
    /// The server's `MAXREDIRECTS`, if announced.
    pub max_redirects: Option<u32>,
    /// Set when the enabled forwarding rules outnumber `maxRedirects`.
    pub forward_limit: Option<ForwardLimitView>,
    /// The limits a rule must keep.
    pub limits: FilterLimitsView,
}

pub(super) fn elsewhere_reason(reason: Elsewhere) -> (ElsewhereReason, Option<u32>) {
    match reason {
        Elsewhere::TooLarge => (ElsewhereReason::TooLarge, None),
        Elsewhere::NotUtf8 => (ElsewhereReason::NotUtf8, None),
        Elsewhere::NotWeMailIt => (ElsewhereReason::NotWemailit, None),
        Elsewhere::OlderFormat(v) => (ElsewhereReason::OlderFormat, Some(v)),
        Elsewhere::NewerFormat(v) => (ElsewhereReason::NewerFormat, Some(v)),
        // `Changed`, and anything a newer engine adds: not editable.
        _ => (ElsewhereReason::Changed, None),
    }
}

impl FiltersView {
    /// Filters in `status`, with nothing read.
    pub fn new(account: AccountId, host: String, status: FiltersStatus) -> Self {
        Self {
            account_id: account.0.to_string(),
            host,
            port: wemailit_core::managesieve::DEFAULT_PORT,
            custom_server: false,
            status,
            version: None,
            editable: false,
            rules: Vec::new(),
            code: Vec::new(),
            made_elsewhere: None,
            scripts: Vec::new(),
            attachments: false,
            max_redirects: None,
            forward_limit: None,
            limits: FilterLimitsView::current(),
        }
    }

    fn ready(account: AccountId, host: String, set: FilterSet) -> Self {
        let mut view = Self::new(account, host, FiltersStatus::Ready);
        view.version = Some(set.version);
        view.scripts = set
            .scripts
            .into_iter()
            .map(|s| FilterScriptView {
                name: s.name,
                active: s.active,
            })
            .collect();
        view.attachments = set.attachments;
        view.max_redirects = set.max_redirects;
        view.forward_limit = set.forward_limit.map(|w| ForwardLimitView {
            forwarding_rules: u32::try_from(w.forwarding_rules).unwrap_or(u32::MAX),
            max_redirects: w.max_redirects,
        });
        match set.content {
            FilterContent::Editable { rules } => {
                view.editable = true;
                view.rules = rules.into_iter().map(Into::into).collect();
                view.code = set.code;
                view.code.resize(view.rules.len(), String::new());
            }
            FilterContent::MadeElsewhere(made) => {
                let (reason, format_version) = elsewhere_reason(made.reason);
                view.made_elsewhere = Some(MadeElsewhereView {
                    script_name: made.script,
                    reason,
                    format_version,
                    text: made.text,
                    forwards_mail: made.forwards_mail,
                });
            }
            // Anything a newer engine adds: not editable, nothing shown.
            _ => {}
        }
        view
    }

    fn of(account: AccountId, filters: Filters) -> Self {
        let mut view = match filters.state {
            FiltersState::Ready(set) => Self::ready(account, filters.host, set),
            FiltersState::SignInRefused => {
                Self::new(account, filters.host, FiltersStatus::SignInRefused)
            }
            // `Unavailable`, and anything a newer engine adds.
            _ => Self::new(account, filters.host, FiltersStatus::Unavailable),
        };
        view.port = filters.port;
        view.custom_server = filters.custom_server;
        view
    }

    /// Where `config`'s filters are kept, on this view.
    fn kept_at(mut self, config: &wemailit_core::AccountConfig) -> Self {
        let (server, custom) = config.filter_server();
        self.host = server.host;
        self.port = server.port;
        self.custom_server = custom;
        self
    }
}

/// `FiltersSaveRequest`: the whole list.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FiltersSaveRequest {
    /// `version` from the filters as loaded.
    pub version: String,
    /// Every rule, in order (at most 500).
    pub rules: Vec<FilterRule>,
}

/// `{ accountId, request }` (the server's path and body).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveFiltersArgs {
    /// Account id.
    pub account_id: i64,
    /// The rules.
    pub request: FiltersSaveRequest,
}

/// `FiltersSaveOutcome`: what a save did. Only `saved` changed anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FiltersSaveOutcome {
    /// Saved; `filters` is how they are now.
    Saved,
    /// The rules on the server changed since they were loaded.
    ChangedElsewhere,
    /// The active script was made elsewhere; WeMailIt never changes it.
    ReadOnly,
    /// The rules need what the server's Sieve lacks.
    MissingExtensions,
    /// The mail server did not accept the rules.
    NotAccepted,
    /// Not enough room for the rules on the mail server.
    NoSpace,
    /// A script named `scriptName` that WeMailIt did not make is in the way.
    NameTaken,
    /// As the filters' `unavailable` status.
    Unavailable,
    /// As the filters' `sign_in_refused` status.
    SignInRefused,
}

/// `FiltersSaveResult`: the answer to a save.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiltersSaveResult {
    /// What happened.
    pub outcome: FiltersSaveOutcome,
    /// `saved`: the filters now; otherwise `null`.
    pub filters: Option<FiltersView>,
    /// `saved`: the server accepted them with a warning.
    pub warnings: bool,
    /// `missing_extensions`: the Sieve extensions missing.
    pub missing_extensions: Vec<String>,
    /// `not_accepted`: over the server's limits.
    pub over_quota: bool,
    /// `name_taken`: the script in the way.
    pub script_name: Option<String>,
}

impl FiltersSaveResult {
    /// A result with only `outcome` set.
    pub fn outcome(outcome: FiltersSaveOutcome) -> Self {
        Self {
            outcome,
            filters: None,
            warnings: false,
            missing_extensions: Vec::new(),
            over_quota: false,
            script_name: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn field_error(field: impl Into<String>, code: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.into(),
        code: code.to_owned(),
        message: message.into(),
    }
}

fn too_many_rules() -> FieldError {
    field_error(
        "rules",
        "too_many",
        format!("Use at most {MAX_RULES} rules."),
    )
}

fn bad_version() -> FieldError {
    field_error("version", "invalid", "Load the filters again, then save.")
}

/// Where a rule problem is, as a field path of the request.
fn problem_field(p: &sieve::RuleProblem) -> String {
    let rule = format!("rules[{}]", p.rule);
    match p.field {
        RuleField::Id => format!("{rule}.id"),
        RuleField::Name => format!("{rule}.name"),
        RuleField::Conditions => format!("{rule}.conditions"),
        RuleField::Condition(i) => format!("{rule}.conditions[{i}]"),
        RuleField::Actions => format!("{rule}.actions"),
        RuleField::Action(i) => format!("{rule}.actions[{i}]"),
    }
}

/// The `422` for rule problems: field paths, the problem's code and
/// WeMailIt's message (never a submitted value).
pub(super) fn invalid_rules(problems: &[sieve::RuleProblem]) -> CommandError {
    CommandError::validation(
        problems
            .iter()
            .take(MAX_PROBLEMS)
            .map(|p| {
                let code = serde_json::to_value(p.problem)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "invalid".to_owned());
                field_error(problem_field(p), &code, p.problem.to_string())
            })
            .collect(),
    )
}

/// What the engine's `busy` means for a read: only the connection limits.
const BUSY_READING: &str =
    "Too many connections to mail servers are open right now. Wait a moment and try again.";

/// What the engine's `busy` means for a save: another save of the account,
/// or the connection limits.
const BUSY_SAVING: &str = "The filters of this account are being saved, or too many \
     connections to mail servers are open right now. Wait a moment and try again.";

/// Rules whose script would be too large.
fn script_too_large() -> FieldError {
    field_error(
        "rules",
        "script_too_large",
        "These rules make a larger filter script than WeMailIt writes. Use fewer rules, or shorter text in them.",
    )
}

/// Maps an engine error of the filter service: its own code and wording
/// (the server's `filters_error`). `saving`: the error of a save (else of a
/// read).
pub(super) fn filters_error(err: &MailError, saving: bool) -> CommandError {
    match err.code {
        MailCode::Busy => CommandError::mail_busy(if saving { BUSY_SAVING } else { BUSY_READING }),
        MailCode::TooLarge if err.field == Some(sieve::SCRIPT_FIELD) => {
            CommandError::validation(vec![script_too_large()])
        }
        MailCode::TooLarge if saving && err.field.is_none() => {
            CommandError::validation(vec![too_many_rules()])
        }
        MailCode::InvalidInput if saving && err.field == Some("filters.version") => {
            CommandError::validation(vec![bad_version()])
        }
        // Anything else the engine refused as too large or invalid is about
        // what the server holds, not the request.
        MailCode::TooLarge | MailCode::InvalidInput => CommandError::new(
            502,
            ErrorCode::FilterServiceFailed,
            "The mail server's filter service (ManageSieve) holds something WeMailIt cannot use.",
        ),
        // The engine's message is written for clients: ManageSieve's own
        // wording, no server text.
        MailCode::Timeout => CommandError::new(504, ErrorCode::FilterServiceFailed, &err.message),
        MailCode::ConnectionFailed | MailCode::ServerRejected => {
            CommandError::new(502, ErrorCode::FilterServiceFailed, &err.message)
        }
        // Not found; no saved password; internal.
        _ => mail_error(err),
    }
}

/// Checks a save request before anything is connected to: the version, the
/// number of rules, then every rule. Returns the engine's rules.
///
/// # Errors
///
/// `422 validation_failed` with the problems.
pub fn check_request(request: FiltersSaveRequest) -> Result<FiltersSave, CommandError> {
    let mut problems = Vec::new();
    if request.rules.len() > MAX_RULES {
        problems.push(too_many_rules());
    }
    if request.version.is_empty() || request.version.chars().count() > MAX_VERSION_CHARS {
        problems.push(bad_version());
    }
    if !problems.is_empty() {
        return Err(CommandError::validation(problems));
    }
    let rules: Vec<sieve::Rule> = request.rules.into_iter().map(Into::into).collect();
    if let Err(problems) = sieve::validate_rules(&rules) {
        return Err(invalid_rules(&problems));
    }
    Ok(FiltersSave {
        version: request.version,
        rules,
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `mail_filters`: the account's filter rules, read from its mail server.
pub(super) async fn filters(
    host: &MailHost,
    args: AccountArgs,
) -> Result<FiltersView, CommandError> {
    host.hit_filters()?;
    let account = AccountId(id(args.account_id)?);
    let filters = host
        .mail()?
        .filters(account)
        .await
        .map_err(|e| filters_error(&e, false))?;
    Ok(FiltersView::of(account, filters))
}

/// `mail_save_filters`: saves the account's filter rules (the whole list).
/// `args` is the raw JSON: like the server, only an object is read as the
/// request.
pub(super) async fn save_filters(
    host: &MailHost,
    args: Value,
) -> Result<FiltersSaveResult, CommandError> {
    host.hit_filters()?;
    if !args.get("request").is_some_and(Value::is_object) {
        return Err(CommandError::invalid_body());
    }
    let args: SaveFiltersArgs = super::mail::parse(args)?;
    let account = AccountId(id(args.account_id)?);
    let save = check_request(args.request)?;
    let mail = host.mail()?;
    let outcome = mail
        .save_filters(account, save)
        .await
        .map_err(|e| filters_error(&e, true))?;
    Ok(match outcome {
        SaveOutcome::Saved {
            filters, warnings, ..
        } => {
            // Where the filters are kept, as read. The rules are saved: a
            // failed lookup leaves the host empty, never turns the answer
            // into an error.
            let config = mail
                .accounts()
                .await
                .ok()
                .and_then(|accounts| accounts.into_iter().find(|a| a.id == account))
                .map(|a| a.config);
            let mut view = FiltersView::ready(account, String::new(), filters);
            if let Some(config) = &config {
                view = view.kept_at(config);
            }
            FiltersSaveResult {
                filters: Some(view),
                warnings,
                ..FiltersSaveResult::outcome(FiltersSaveOutcome::Saved)
            }
        }
        SaveOutcome::Invalid(problems) => return Err(invalid_rules(&problems)),
        SaveOutcome::ChangedElsewhere => {
            FiltersSaveResult::outcome(FiltersSaveOutcome::ChangedElsewhere)
        }
        SaveOutcome::ReadOnly => FiltersSaveResult::outcome(FiltersSaveOutcome::ReadOnly),
        SaveOutcome::MissingExtensions(missing) => FiltersSaveResult {
            missing_extensions: missing,
            ..FiltersSaveResult::outcome(FiltersSaveOutcome::MissingExtensions)
        },
        SaveOutcome::NotAccepted { quota } => FiltersSaveResult {
            over_quota: quota,
            ..FiltersSaveResult::outcome(FiltersSaveOutcome::NotAccepted)
        },
        SaveOutcome::NoSpace => FiltersSaveResult::outcome(FiltersSaveOutcome::NoSpace),
        SaveOutcome::NameTaken(name) => FiltersSaveResult {
            script_name: Some(name),
            ..FiltersSaveResult::outcome(FiltersSaveOutcome::NameTaken)
        },
        SaveOutcome::SignInRefused => FiltersSaveResult::outcome(FiltersSaveOutcome::SignInRefused),
        // `Unavailable`, and anything a newer engine adds: nothing saved.
        _ => FiltersSaveResult::outcome(FiltersSaveOutcome::Unavailable),
    })
}

// ---------------------------------------------------------------------------
// Apply To Mail Already Here (`mail_apply_filter`)
// ---------------------------------------------------------------------------

/// Largest arguments of `mail_apply_filter`, in bytes of JSON: the server's
/// body limit for the apply route (256 KiB).
pub const MAX_APPLY_ARGS_BYTES: usize = 256 * 1024;

/// `FilterApplyMode`: count only, or carry the rule out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterApplyMode {
    /// Count the matching messages in Inbox; nothing changes.
    Count,
    /// Change them (at most `cap` in one go, newest first).
    Apply,
}

/// `FilterApplyRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterApplyRequest {
    /// Count or apply.
    pub mode: FilterApplyMode,
    /// The rule (it need not be saved yet).
    pub rule: FilterRule,
}

/// `{ accountId, request }` (the server's path and body).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyFilterArgs {
    /// Account id.
    pub account_id: i64,
    /// What to do.
    pub request: FilterApplyRequest,
}

/// `FilterApplyOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterApplyOutcome {
    /// Counted; nothing changed.
    Counted,
    /// Carried out.
    Applied,
    /// The rule checks a header WeMailIt does not keep (A Header).
    CannotCheck,
    /// The rule only forwards or copies: nothing applies to old mail.
    NothingToApply,
    /// The rule moves to a folder the account does not have.
    FolderMissing,
}

/// `FilterNotApplied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterNotApplied {
    /// Forward To: old mail is never forwarded.
    ForwardTo,
    /// Copy To Folder.
    CopyTo,
}

/// `FilterApplyResult`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterApplyResult {
    /// What happened.
    pub outcome: FilterApplyOutcome,
    /// The folder looked at: the account's Inbox.
    pub folder_id: String,
    /// Its name.
    pub folder_name: String,
    /// Messages kept for that folder.
    pub total: u32,
    /// Messages looked at (the newest, at most 50 000).
    pub scanned: u32,
    /// Messages that match.
    pub matched: u32,
    /// `applied`: messages changed.
    pub changed: u32,
    /// `applied`: messages the mail server did not change.
    pub failed: u32,
    /// `applied`: matching messages over `cap`, left as they are.
    pub remaining: u32,
    /// `applied`: messages moved whose Mark Read or Flag could not be set
    /// (also counted in `failed`).
    pub partly_changed: u32,
    /// The most messages changed in one go.
    pub cap: u32,
    /// Actions never applied to mail already here.
    pub not_applied: Vec<FilterNotApplied>,
    /// `cannot_check`: the header the rule checks.
    pub header: Option<String>,
    /// `folder_missing`: the folder the rule names.
    pub missing_folder: Option<String>,
}

impl FilterApplyResult {
    /// The engine's answer on the wire.
    pub fn of(r: wemailit_core::filter_apply::RuleApplication) -> Self {
        use wemailit_core::filter_apply::{ApplyOutcome, NotApplied};
        let (outcome, header, missing_folder) = match r.outcome {
            ApplyOutcome::Counted => (FilterApplyOutcome::Counted, None, None),
            ApplyOutcome::Applied => (FilterApplyOutcome::Applied, None, None),
            ApplyOutcome::CannotCheck { header } => {
                (FilterApplyOutcome::CannotCheck, Some(header), None)
            }
            ApplyOutcome::FolderMissing { folder } => {
                (FilterApplyOutcome::FolderMissing, None, Some(folder))
            }
            // `NothingToApply`, and anything a newer engine adds.
            _ => (FilterApplyOutcome::NothingToApply, None, None),
        };
        Self {
            outcome,
            folder_id: r.folder.0.to_string(),
            folder_name: r.folder_name,
            total: r.total,
            scanned: r.scanned,
            matched: r.matched,
            changed: r.changed,
            failed: r.failed,
            remaining: r.remaining,
            partly_changed: r.partly_changed,
            cap: r.cap,
            not_applied: r
                .not_applied
                .into_iter()
                .map(|n| match n {
                    NotApplied::CopyTo => FilterNotApplied::CopyTo,
                    NotApplied::ForwardTo => FilterNotApplied::ForwardTo,
                })
                .collect(),
            header,
            missing_folder,
        }
    }
}

/// The `422` for problems of the one rule of an apply request (`rule.…`,
/// the server's `invalid_rule`).
pub(super) fn invalid_rule(problems: &[sieve::RuleProblem]) -> CommandError {
    CommandError::validation(
        problems
            .iter()
            .take(MAX_PROBLEMS)
            .map(|p| {
                let code = serde_json::to_value(p.problem)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "invalid".to_owned());
                let field = problem_field(p);
                let field = field
                    .strip_prefix("rules[0]")
                    .map_or_else(|| "rule".to_owned(), |rest| format!("rule{rest}"));
                field_error(field, &code, p.problem.to_string())
            })
            .collect(),
    )
}

/// Maps an engine error of an apply request (the server's `apply_error`).
pub(super) fn apply_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::Busy => CommandError::mail_busy(
            "Other changes to your mail are still being made, or too many connections to mail \
             servers are open right now. Wait a moment and try again.",
        ),
        MailCode::InvalidInput if err.field == Some("folder") => {
            CommandError::validation(vec![field_error(
                "rule",
                "no_inbox",
                "This account has no Inbox WeMailIt knows of yet. Sync the account, then try again.",
            )])
        }
        MailCode::InvalidInput => CommandError::validation(vec![field_error(
            "rule",
            "invalid",
            "This rule cannot be applied.",
        )]),
        _ => super::error::action_error(err),
    }
}

/// `mail_apply_filter`: Apply To Mail Already Here, one rule carried out
/// once on the messages already in the account's Inbox (counted first with
/// `count`). `args` is the raw JSON: like the server, only an object is
/// read as the request.
pub(super) async fn apply_filter(
    host: &MailHost,
    args: Value,
) -> Result<FilterApplyResult, CommandError> {
    host.hit_filter_apply()?;
    if !args.get("request").is_some_and(Value::is_object) {
        return Err(CommandError::invalid_body());
    }
    let args: ApplyFilterArgs = super::mail::parse(args)?;
    let account = AccountId(id(args.account_id)?);
    let rule: sieve::Rule = args.request.rule.into();
    if let Err(problems) = sieve::validate_rules(std::slice::from_ref(&rule)) {
        return Err(invalid_rule(&problems));
    }
    let mode = match args.request.mode {
        FilterApplyMode::Count => wemailit_core::filter_apply::ApplyMode::Count,
        FilterApplyMode::Apply => wemailit_core::filter_apply::ApplyMode::Apply,
    };
    let mail = host.mail()?;
    if mode == wemailit_core::filter_apply::ApplyMode::Count {
        return mail
            .apply_filter_rule(account, rule, mode)
            .await
            .map(FilterApplyResult::of)
            .map_err(|e| apply_error(&e));
    }
    // Changing mail: an action slot, in a task of its own that neither a
    // closed window nor app exit cuts off (as `mail_move`).
    let slot = host.action_slot()?;
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _held = (slot, guard);
        mail.apply_filter_rule(account, rule, mode).await
    });
    match task.await {
        Ok(Ok(result)) => Ok(FilterApplyResult::of(result)),
        Ok(Err(e)) => Err(apply_error(&e)),
        Err(_) => Err(CommandError::internal()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::super::limits::{Policy, WindowLimit};
    use super::super::mail::dispatch;
    use super::*;

    fn sample() -> Value {
        json!({
            "id": "r1", "name": "Invoices", "enabled": true, "match": "any",
            "conditions": [
                { "field": "from", "op": "contains", "value": "billing@" },
                { "field": "to_or_cc", "op": "is", "value": "me@example.org" },
                { "field": "subject", "op": "begins_with", "value": "Invoice" },
                { "field": "header", "header": "List-Id", "op": "matches_pattern", "value": "*.example" },
                { "field": "size", "op": "larger_than", "amount": 10, "unit": "mb" },
                { "field": "has_attachment" }
            ],
            "actions": [
                { "action": "move_to", "folder": "Invoices" },
                { "action": "copy_to", "folder": "Archive" },
                { "action": "mark_read" },
                { "action": "flag" },
                { "action": "forward_to", "address": "a@example.net" }
            ],
            "stop": true
        })
    }

    fn request(version: &str, rules: &[Value]) -> FiltersSaveRequest {
        serde_json::from_value(json!({ "version": version, "rules": rules })).unwrap()
    }

    fn fields(e: &CommandError) -> Vec<(String, String)> {
        e.fields
            .iter()
            .flatten()
            .map(|f| (f.field.clone(), f.code.clone()))
            .collect()
    }

    /// The wire form is the engine's own, field for field, both ways.
    #[test]
    fn rules_cross_the_wire_unchanged() {
        let wire: FilterRule = serde_json::from_value(sample()).unwrap();
        let rule: sieve::Rule = wire.clone().into();
        assert_eq!(serde_json::to_value(&rule).unwrap(), sample());
        assert_eq!(FilterRule::from(rule), wire);
        let trash: FilterAction =
            serde_json::from_str(r#"{"action":"move_to_trash","folder":"Trash"}"#).unwrap();
        assert_eq!(
            trash,
            FilterAction::MoveToTrash {
                folder: "Trash".into()
            }
        );
    }

    #[test]
    fn unknown_fields_and_kinds_are_refused() {
        for bad in [
            r#"{"field":"body","op":"contains","value":"x"}"#,
            r#"{"field":"from","op":"contains","value":"x","extra":1}"#,
            r#"{"field":"has_attachment","value":"x"}"#,
        ] {
            assert!(
                serde_json::from_str::<FilterCondition>(bad).is_err(),
                "{bad}"
            );
        }
        for bad in [
            r#"{"action":"discard"}"#,
            r#"{"action":"mark_read","folder":"x"}"#,
            r#"{"action":"flag","x":1}"#,
            r#"{"action":"move_to","folder":"x","x":1}"#,
        ] {
            assert!(serde_json::from_str::<FilterAction>(bad).is_err(), "{bad}");
        }
        // The field-less kinds are still just their tag on the wire.
        assert_eq!(
            serde_json::to_value(FilterCondition::HasAttachment {}).unwrap(),
            json!({ "field": "has_attachment" })
        );
        assert_eq!(
            serde_json::to_value(FilterAction::MarkRead {}).unwrap(),
            json!({ "action": "mark_read" })
        );
        assert!(serde_json::from_value::<SaveFiltersArgs>(
            json!({ "accountId": 1, "request": { "version": "none", "rules": [], "accountId": "2" } })
        )
        .is_err());
    }

    #[test]
    fn a_valid_request_passes() {
        let save = check_request(request("none", &[sample()])).unwrap();
        assert_eq!(save.version, "none");
        assert_eq!(save.rules.len(), 1);
    }

    #[test]
    fn bad_rules_name_the_field_and_never_the_value() {
        let mut bad = sample();
        bad["actions"] = json!([{ "action": "forward_to", "address": "not an address <secret>" }]);
        let mut second = sample();
        second["id"] = json!("r2");
        second["conditions"][1] =
            json!({ "field": "header", "header": "Bad Name", "op": "is", "value": "x" });
        let e = check_request(request("none", &[bad, second])).unwrap_err();
        assert_eq!((e.status, e.code), (422, ErrorCode::ValidationFailed));
        let found = fields(&e);
        assert!(
            found.contains(&("rules[0].actions[0]".into(), "bad_address".into())),
            "{found:?}"
        );
        assert!(
            found.contains(&("rules[1].conditions[1]".into(), "bad_header_name".into())),
            "{found:?}"
        );
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            !json.contains("secret") && !json.contains("Bad Name"),
            "{json}"
        );
    }

    #[test]
    fn too_many_rules_and_bad_versions_are_refused_before_the_rules() {
        let rules: Vec<Value> = (0..=MAX_RULES)
            .map(|i| {
                let mut r = sample();
                r["id"] = json!(format!("r{i}"));
                r
            })
            .collect();
        let e = check_request(request("none", &rules)).unwrap_err();
        assert_eq!(fields(&e), [("rules".to_owned(), "too_many".to_owned())]);

        for version in [String::new(), "v".repeat(MAX_VERSION_CHARS + 1)] {
            // An invalid rule too: the version is reported, not the rule.
            let mut bad = sample();
            bad["name"] = json!("");
            let e = check_request(request(&version, &[bad])).unwrap_err();
            assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        }
        let longest = "v".repeat(MAX_VERSION_CHARS);
        assert!(check_request(request(&longest, &[])).is_ok());
    }

    #[test]
    fn filter_service_errors_keep_their_own_code() {
        let with = |code, field| MailError {
            retry_after: None,
            picture: None,
            code,
            message: "The filter service could not be reached.".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        let err = |code| with(code, None);
        for (code, status, wire) in [
            (MailCode::ConnectionFailed, 502, "filter_service_failed"),
            (MailCode::ServerRejected, 502, "filter_service_failed"),
            (MailCode::Timeout, 504, "filter_service_failed"),
            (MailCode::Busy, 429, "mail_busy"),
            (MailCode::TooLarge, 422, "validation_failed"),
            // Not the version: something the server holds.
            (MailCode::InvalidInput, 502, "filter_service_failed"),
            (MailCode::NotFound, 404, "not_found"),
            (
                MailCode::AuthenticationFailed,
                422,
                "mail_authentication_failed",
            ),
            (MailCode::Internal, 500, "internal"),
        ] {
            let e = filters_error(&err(code), true);
            assert_eq!((e.status, e.code.as_str()), (status, wire), "{code:?}");
        }
        assert_eq!(
            filters_error(&err(MailCode::Timeout), true).message,
            "The filter service could not be reached."
        );
        // The version, and the script's size, are the request's.
        let e = filters_error(&with(MailCode::InvalidInput, Some("filters.version")), true);
        assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        let e = filters_error(&with(MailCode::TooLarge, Some(sieve::SCRIPT_FIELD)), true);
        assert_eq!(
            fields(&e),
            [("rules".to_owned(), "script_too_large".to_owned())]
        );
        // A read has no rules: too large there is the server's.
        let e = filters_error(&err(MailCode::TooLarge), false);
        assert_eq!((e.status, e.code.as_str()), (502, "filter_service_failed"));
        // Busy says what is true for each.
        let read = filters_error(&err(MailCode::Busy), false).message;
        let save = filters_error(&err(MailCode::Busy), true).message;
        assert!(!read.contains("being saved"), "{read}");
        assert!(
            save.contains("being saved") && save.contains("connections"),
            "{save}"
        );
    }

    /// Every request counts before anything is looked at, a save with bad
    /// rules too; nothing reaches an engine (there is none).
    #[tokio::test]
    async fn filter_requests_are_rate_limited() {
        let policy = Policy {
            filters: WindowLimit {
                max: 3,
                window: Duration::from_secs(60),
            },
            ..Policy::desktop()
        };
        let mail = MailHost::with_policy(None, policy);
        let e = dispatch(&mail, "mail_filters", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        let e = dispatch(
            &mail,
            "mail_save_filters",
            json!({ "accountId": 1, "request": { "version": "", "rules": [] } }),
        )
        .await
        .unwrap_err();
        assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        let e = dispatch(&mail, "mail_filters", json!({ "accountId": 0 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "not_found");
        for name in ["mail_filters", "mail_save_filters"] {
            let e = dispatch(&mail, name, json!({ "accountId": 1 }))
                .await
                .unwrap_err();
            assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429), "{name}");
            assert!(e.retry_after_seconds.is_some());
        }
        assert_eq!(
            Policy::desktop().filters,
            WindowLimit {
                max: 30,
                window: Duration::from_secs(60)
            }
        );
    }

    #[tokio::test]
    async fn save_arguments_are_checked_before_the_engine() {
        let mail = MailHost::new(None);
        for bad in [
            json!({ "accountId": 1 }),
            json!({ "accountId": 1, "request": ["none", []] }),
            json!({ "accountId": 1, "request": { "version": "none" } }),
            json!({ "accountId": "1", "request": { "version": "none", "rules": [] } }),
            json!({ "accountId": 1, "request": { "version": "none", "rules": [] }, "x": 1 }),
        ] {
            let e = dispatch(&mail, "mail_save_filters", bad.clone())
                .await
                .unwrap_err();
            assert_eq!(e.code.as_str(), "invalid_body", "{bad}");
        }
        let e = dispatch(
            &mail,
            "mail_save_filters",
            json!({ "accountId": -1, "request": { "version": "none", "rules": [] } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "not_found");
        // Valid: only now is the (missing) engine needed.
        let e = dispatch(
            &mail,
            "mail_save_filters",
            json!({ "accountId": 1, "request": { "version": "none", "rules": [sample()] } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        // Larger than the server's body limit.
        let huge = "x".repeat(MAX_FILTERS_ARGS_BYTES + 1);
        let e = dispatch(
            &mail,
            "mail_save_filters",
            json!({ "accountId": 1, "request": { "version": huge, "rules": [] } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "payload_too_large");
    }

    /// Apply To Mail Already Here counts before anything is looked at, a bad
    /// request too; nothing reaches an engine (there is none).
    #[tokio::test]
    async fn apply_requests_are_rate_limited() {
        let policy = Policy {
            filter_apply: WindowLimit {
                max: 2,
                window: Duration::from_secs(60),
            },
            ..Policy::desktop()
        };
        let mail = MailHost::with_policy(None, policy);
        let ok = json!({ "accountId": 1, "request": { "mode": "count", "rule": sample() } });
        let e = dispatch(&mail, "mail_apply_filter", ok.clone())
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        let e = dispatch(&mail, "mail_apply_filter", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "invalid_body");
        let e = dispatch(&mail, "mail_apply_filter", ok).await.unwrap_err();
        assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429));
        assert!(e.retry_after_seconds.is_some());
        // The filters window is a separate one.
        let e = dispatch(&mail, "mail_filters", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        assert_eq!(
            Policy::desktop().filter_apply,
            WindowLimit {
                max: 20,
                window: Duration::from_secs(60)
            }
        );
    }

    #[tokio::test]
    async fn apply_arguments_are_checked_before_the_engine() {
        let mail = MailHost::new(None);
        for bad in [
            json!({ "accountId": 1 }),
            json!({ "accountId": 1, "request": [] }),
            json!({ "accountId": 1, "request": { "mode": "count" } }),
            json!({ "accountId": 1, "request": { "mode": "delete", "rule": sample() } }),
            json!({ "accountId": 1, "request": { "mode": "count", "rule": sample(), "x": 1 } }),
            json!({ "accountId": "1", "request": { "mode": "count", "rule": sample() } }),
        ] {
            let e = dispatch(&mail, "mail_apply_filter", bad.clone())
                .await
                .unwrap_err();
            assert_eq!(e.code.as_str(), "invalid_body", "{bad}");
        }
        let e = dispatch(
            &mail,
            "mail_apply_filter",
            json!({ "accountId": 0, "request": { "mode": "count", "rule": sample() } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "not_found");
        // A rule that is not valid: its problems, under "rule".
        let mut nameless = sample();
        nameless["name"] = json!("");
        let e = dispatch(
            &mail,
            "mail_apply_filter",
            json!({ "accountId": 1, "request": { "mode": "apply", "rule": nameless } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.status, 422);
        let found = fields(&e);
        assert!(
            !found.is_empty() && found.iter().all(|(f, _)| f.starts_with("rule")),
            "{found:?}"
        );
        // Larger than the server's body limit.
        let mut big = sample();
        big["name"] = json!("x".repeat(MAX_APPLY_ARGS_BYTES + 1));
        let e = dispatch(
            &mail,
            "mail_apply_filter",
            json!({ "accountId": 1, "request": { "mode": "count", "rule": big } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "payload_too_large");
    }
}
