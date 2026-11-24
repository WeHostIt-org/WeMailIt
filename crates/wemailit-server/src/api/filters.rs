//! Filters (Settings → Filters, `design/mockups/filters.html`):
//! `GET` and `PUT /mail/accounts/{accountId}/filters`, an account's filter
//! rules kept on its mail server ([`wemailit_core::filters`]).
//!
//! # Access
//!
//! The mail access class, like reading mail: the signed-in person's own
//! accounts only (another person's account is `404 not_found`, exactly like
//! one that does not exist), within the accounts the session may open (a
//! Mailbox Login session: only its account), never for a recovery or single
//! sign-on session (`403 forbidden`). The `PUT` is CSRF-protected. Every
//! request counts towards the person's `mail_filters` limit (30 a minute)
//! before the account is looked at.
//!
//! # What reaches the mail server
//!
//! The server connects to the account's own mail host (its IMAP host) on port
//! 4190 with STARTTLS, under the connect policy's ManageSieve rule (that port,
//! that host only, addresses vetted as for the IMAP endpoint), and signs in
//! with the account's saved user name and password.
//!
//! # Validation
//!
//! At most [`MAX_RULES`] rules, a body of at most [`MAX_FILTERS_BODY_BYTES`],
//! and every rule as [`wemailit_core::sieve::validate_rules`] checks it
//! (lengths, control characters, header names, sizes, folders, one full
//! address per forward): `422 validation_failed` with one field error per
//! problem (`rules[2].conditions[0]`, code like `bad_address`), before any
//! connection. Nothing in a rule is ever echoed in an error.
//!
//! # The mail server's text
//!
//! Never returned or logged: refusals are outcomes and codes, errors of the
//! filter service are `filter_service_failed` with WeMailIt's wording.
//!
//! # Audit log
//!
//! A save that stored rules records, compared with the rules that were in
//! effect before (as the engine read them in that save), each forward that is
//! new, has another address or was switched on (`mail.filter_forward_added`)
//! and each one removed or switched off (`mail.filter_forward_removed`): the
//! person, the account, how the session signed in (`method`), the client's
//! address, the rule id and the forward address ([`forward_changes`]).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::filters::{
    FilterContent, FilterSet, Filters, FiltersSave, FiltersState, SaveOutcome, MAX_VERSION_CHARS,
};
use wemailit_core::sieve::{self, Elsewhere, RuleField};
use wemailit_core::{AccountId, ErrorCode as MailCode, MailError};

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{parse_json, payload_too_large, require_json};
use super::mail::{mail_error, not_found, parse_id, MailAccess};
use super::send::mail_busy;

/// Most rules in one list ([`wemailit_core::sieve::MAX_RULES`]).
pub const MAX_RULES: usize = sieve::MAX_RULES;

/// Largest `PUT` body: the largest script WeMailIt writes, twice.
pub const MAX_FILTERS_BODY_BYTES: usize = 2 * sieve::MAX_SCRIPT_BYTES;

// ---------------------------------------------------------------------------
// Rules on the wire (the engine's `sieve::Rule`, field for field)
// ---------------------------------------------------------------------------

/// Whether all conditions or any one of them must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterMatch {
    /// Every condition must match.
    All,
    /// One condition is enough.
    Any,
}

/// How a text condition compares (ignoring case).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterTextOp {
    /// Contains the text.
    Contains,
    /// Is exactly the text.
    Is,
    /// Begins with the text (`*`, `?` and `\` in it taken literally).
    BeginsWith,
    /// Ends with the text (`*`, `?` and `\` in it taken literally).
    EndsWith,
    /// Matches the text as a pattern: `*` any text, `?` one character.
    MatchesPattern,
}

/// Larger or smaller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterSizeOp {
    /// Is Larger Than.
    LargerThan,
    /// Is Smaller Than.
    SmallerThan,
}

/// KB (1024 bytes) or MB (1024² bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterSizeUnit {
    /// Kilobytes.
    Kb,
    /// Megabytes.
    Mb,
}

/// What a condition checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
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
        /// The header's name: printable ASCII without spaces or `:`.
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
    /// Has An Attachment (only when the filters' `attachments` is true).
    HasAttachment {},
}

/// What a rule does with a matching message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FilterAction {
    /// Move To Folder (at most one, not with `move_to_trash`).
    MoveTo {
        /// The folder's full name as in the folder list (`name`).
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
    /// Delete: move to the account's Trash folder (nothing is deleted for
    /// good).
    MoveToTrash {
        /// The Trash folder's full name.
        folder: String,
    },
    /// Forward To one address, always keeping a copy here (at most one).
    ForwardTo {
        /// One full address, `name@example.net`.
        address: String,
    },
}

/// One filter rule. Rules run in list order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterRule {
    /// Stable id, unique in the list: 1 to 64 ASCII letters, digits, `-` or
    /// `_` (the client makes it).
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
            conditions: r
                .conditions
                .into_iter()
                .map(|c| match c {
                    FilterCondition::From { op, value } => sieve::Condition::From {
                        op: text_op(op),
                        value,
                    },
                    FilterCondition::ToOrCc { op, value } => sieve::Condition::ToOrCc {
                        op: text_op(op),
                        value,
                    },
                    FilterCondition::Subject { op, value } => sieve::Condition::Subject {
                        op: text_op(op),
                        value,
                    },
                    FilterCondition::Header { header, op, value } => sieve::Condition::Header {
                        header,
                        op: text_op(op),
                        value,
                    },
                    FilterCondition::Size { op, amount, unit } => sieve::Condition::Size {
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
                    FilterCondition::HasAttachment {} => sieve::Condition::HasAttachment,
                })
                .collect(),
            actions: r
                .actions
                .into_iter()
                .map(|a| match a {
                    FilterAction::MoveTo { folder } => sieve::Action::MoveTo { folder },
                    FilterAction::CopyTo { folder } => sieve::Action::CopyTo { folder },
                    FilterAction::MarkRead {} => sieve::Action::MarkRead,
                    FilterAction::Flag {} => sieve::Action::Flag,
                    FilterAction::MoveToTrash { folder } => sieve::Action::MoveToTrash { folder },
                    FilterAction::ForwardTo { address } => sieve::Action::ForwardTo { address },
                })
                .collect(),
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
            conditions: r
                .conditions
                .into_iter()
                .map(|c| match c {
                    sieve::Condition::From { op, value } => FilterCondition::From {
                        op: text_op_view(op),
                        value,
                    },
                    sieve::Condition::ToOrCc { op, value } => FilterCondition::ToOrCc {
                        op: text_op_view(op),
                        value,
                    },
                    sieve::Condition::Subject { op, value } => FilterCondition::Subject {
                        op: text_op_view(op),
                        value,
                    },
                    sieve::Condition::Header { header, op, value } => FilterCondition::Header {
                        header,
                        op: text_op_view(op),
                        value,
                    },
                    sieve::Condition::Size { op, amount, unit } => FilterCondition::Size {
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
                    sieve::Condition::HasAttachment => FilterCondition::HasAttachment {},
                })
                .collect(),
            actions: r
                .actions
                .into_iter()
                .map(|a| match a {
                    sieve::Action::MoveTo { folder } => FilterAction::MoveTo { folder },
                    sieve::Action::CopyTo { folder } => FilterAction::CopyTo { folder },
                    sieve::Action::MarkRead => FilterAction::MarkRead {},
                    sieve::Action::Flag => FilterAction::Flag {},
                    sieve::Action::MoveToTrash { folder } => FilterAction::MoveToTrash { folder },
                    sieve::Action::ForwardTo { address } => FilterAction::ForwardTo { address },
                })
                .collect(),
            stop: r.stop,
        }
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// Whether the account's filters could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FiltersStatus {
    /// Read: see the other fields.
    Ready,
    /// The mail server has no filter service WeMailIt can use (nothing
    /// answered on port 4190, or not like ManageSieve, or without
    /// encryption). Mail is not affected.
    Unavailable,
    /// The filter service refused the account's password although mail works
    /// with it (Sieve access off for the mailbox, or an app password without
    /// it).
    SignInRefused,
}

/// Why a script cannot be edited in WeMailIt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElsewhereReason {
    /// Larger than WeMailIt ever writes.
    TooLarge,
    /// Not UTF-8 text.
    NotUtf8,
    /// Made by another program (SOGo, Roundcube, a script editor) or by hand.
    NotWemailit,
    /// A WeMailIt script in an older format this version no longer reads.
    OlderFormat,
    /// A WeMailIt script in a newer format (a newer WeMailIt wrote it).
    NewerFormat,
    /// WeMailIt's script, changed by hand or by another program.
    Changed,
}

/// One script on the mail server.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FilterScriptView {
    /// Its name.
    pub name: String,
    /// Whether it is the one that runs.
    pub active: bool,
}

/// The active script, made elsewhere: shown read-only, never changed.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MadeElsewhereView {
    /// The script's name.
    pub script_name: String,
    /// Why WeMailIt cannot edit it.
    pub reason: ElsewhereReason,
    /// For `older_format` and `newer_format`: the format's number.
    pub format_version: Option<u32>,
    /// The script's text (shown as is, as text); `null` when too large.
    pub text: Option<String>,
    /// `redirect`, `notify` or `include` appears as code (outside comments
    /// and strings): it seems to send mail elsewhere.
    pub forwards_mail: bool,
}

/// More enabled forwarding rules than the mail server carries out for one
/// message: a message matching more of them is kept in Inbox with none of
/// the rules applied.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForwardLimitView {
    /// Enabled rules that forward.
    pub forwarding_rules: u32,
    /// The server's limit for one message (`MAXREDIRECTS`).
    pub max_redirects: u32,
}

/// The limits a rule must keep (the same the server checks).
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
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
    fn current() -> Self {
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

/// An account's filters.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FiltersView {
    /// The account.
    pub account_id: String,
    /// The mail host the filters are kept on (the account's IMAP host).
    pub host: String,
    /// Whether they could be read.
    pub status: FiltersStatus,
    /// `ready`: the version to send back when saving (opaque); `null`
    /// otherwise.
    pub version: Option<String>,
    /// `ready` and the active script is WeMailIt's (or there is none): the
    /// rules can be edited. `false` when it was made elsewhere.
    pub editable: bool,
    /// The rules, in order (empty unless `editable`).
    pub rules: Vec<FilterRule>,
    /// The active script when it was made elsewhere: read-only.
    pub made_elsewhere: Option<MadeElsewhereView>,
    /// The scripts on the mail server; only the active one runs.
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

fn elsewhere_reason(reason: Elsewhere) -> (ElsewhereReason, Option<u32>) {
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
    fn new(account: AccountId, host: String, status: FiltersStatus) -> Self {
        Self {
            account_id: account.0.to_string(),
            host,
            status,
            version: None,
            editable: false,
            rules: Vec::new(),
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
        match filters.state {
            FiltersState::Ready(set) => Self::ready(account, filters.host, set),
            FiltersState::SignInRefused => {
                Self::new(account, filters.host, FiltersStatus::SignInRefused)
            }
            // `Unavailable`, and anything a newer engine adds.
            _ => Self::new(account, filters.host, FiltersStatus::Unavailable),
        }
    }
}

/// The body of `PUT /mail/accounts/{accountId}/filters`: the whole list.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FiltersSaveRequest {
    /// `version` from the filters as loaded.
    pub version: String,
    /// Every rule, in order (at most 500).
    pub rules: Vec<FilterRule>,
}

/// What a save did. Only `saved` changed anything on the mail server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FiltersSaveOutcome {
    /// Saved; `filters` is how they are now. The rules that were in effect
    /// before are kept on the server as the script `wemailit-previous`
    /// (`warnings` is also set when they could not be).
    Saved,
    /// The rules on the server changed since they were loaded (in SOGo,
    /// Mailcow or another WeMailIt). Nothing was saved: load them again.
    ChangedElsewhere,
    /// The active script was made elsewhere; WeMailIt never changes it.
    ReadOnly,
    /// The rules need what the server's Sieve lacks (`missingExtensions`).
    MissingExtensions,
    /// The mail server did not accept the rules (`overQuota`: over its
    /// limits). Nothing was changed.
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

/// The answer to a save.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FiltersSaveResult {
    /// What happened.
    pub outcome: FiltersSaveOutcome,
    /// `saved`: the filters now; otherwise `null`.
    pub filters: Option<FiltersView>,
    /// `saved`: the server accepted them with a warning (its text is not
    /// shown), or the rules before could not be kept as `wemailit-previous`.
    pub warnings: bool,
    /// `missing_extensions`: the Sieve extensions missing, e.g. `mime`.
    pub missing_extensions: Vec<String>,
    /// `not_accepted`: over the server's limits.
    pub over_quota: bool,
    /// `name_taken`: the script in the way.
    pub script_name: Option<String>,
}

impl FiltersSaveResult {
    fn outcome(outcome: FiltersSaveOutcome) -> Self {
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
// Forwards in the audit log
// ---------------------------------------------------------------------------

/// A forward a save switched on or off, for the audit log
/// ([`MailAccess::audit_filter_forwards`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForwardChange {
    /// On (`true`) or off.
    pub added: bool,
    /// The rule's id.
    pub rule: String,
    /// The forward address.
    pub address: String,
    /// Why: `new`, `address_changed`, `switched_on`; `removed`,
    /// `switched_off`.
    pub change: &'static str,
    /// `address_changed`: the address before.
    pub previous_address: Option<String>,
}

impl ForwardChange {
    pub(crate) fn action(&self) -> &'static str {
        if self.added {
            "mail.filter_forward_added"
        } else {
            "mail.filter_forward_removed"
        }
    }

    pub(crate) fn details(&self, account: AccountId, method: &str) -> serde_json::Value {
        let mut details = serde_json::json!({
            "account": account.0,
            "method": method,
            "rule": self.rule,
            "address": self.address,
            "change": self.change,
        });
        if let Some(previous) = &self.previous_address {
            details["previousAddress"] = serde_json::Value::from(previous.as_str());
        }
        details
    }
}

/// The address a rule forwards to while it is on, if any.
fn live_forward(rule: &sieve::Rule) -> Option<&str> {
    rule.enabled.then(|| rule.forwards_to()).flatten()
}

/// The forwards `after` switches on or off compared with `before` (the rules
/// in effect before the save), matched by rule id: a forward that is new, has
/// another address or was switched on is added; one removed or switched off
/// is removed (an address change is one added entry naming the address
/// before).
pub(crate) fn forward_changes(before: &[sieve::Rule], after: &[sieve::Rule]) -> Vec<ForwardChange> {
    let find = |rules: &[sieve::Rule], id: &str| rules.iter().find(|r| r.id == id).cloned();
    let mut changes = Vec::new();
    for rule in after {
        let Some(address) = live_forward(rule) else {
            continue;
        };
        let old = find(before, &rule.id);
        let (change, previous_address) = match old.as_ref() {
            None => ("new", None),
            Some(old) => match (live_forward(old), old.forwards_to()) {
                (Some(a), _) if a == address => continue,
                (None, Some(a)) if a == address => ("switched_on", None),
                (Some(a), _) | (None, Some(a)) => ("address_changed", Some(a.to_owned())),
                (None, None) => ("new", None),
            },
        };
        changes.push(ForwardChange {
            added: true,
            rule: rule.id.clone(),
            address: address.to_owned(),
            change,
            previous_address,
        });
    }
    for old in before {
        let Some(address) = live_forward(old) else {
            continue;
        };
        let change = match find(after, &old.id) {
            None => "removed",
            Some(new) => match (live_forward(&new), new.forwards_to()) {
                // Still on (same address), or replaced: recorded as added.
                (Some(_), _) => continue,
                (None, Some(_)) => "switched_off",
                (None, None) => "removed",
            },
        };
        changes.push(ForwardChange {
            added: false,
            rule: old.id.clone(),
            address: address.to_owned(),
            change,
            previous_address: None,
        });
    }
    changes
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
pub(crate) fn invalid_rules(problems: &[sieve::RuleProblem]) -> AppError {
    let mut e = crate::settings::Errors::default();
    for p in problems.iter().take(200) {
        let code = serde_json::to_value(p.problem)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "invalid".to_owned());
        e.add(problem_field(p), &code, p.problem.to_string());
    }
    AppError::validation(e.into_vec())
}

/// What the engine's `busy` means for a read: only the connection limits.
pub(crate) const BUSY_READING: &str =
    "Too many connections to mail servers are open right now. Wait a moment and try again.";

/// What the engine's `busy` means for a save: another save of the account,
/// or the connection limits.
pub(crate) const BUSY_SAVING: &str = "The filters of this account are being saved, or too many \
     connections to mail servers are open right now. Wait a moment and try again.";

/// The `422` for rules whose script would be too large.
pub(crate) const SCRIPT_TOO_LARGE: &str =
    "These rules make a larger filter script than WeMailIt writes. Use fewer rules, or shorter text in them.";

/// Maps an engine error of the filter service: its own code and wording.
/// `saving`: the error of a save (else of a read).
fn filters_error(err: &MailError, saving: bool) -> AppError {
    match err.code {
        MailCode::Busy => mail_busy(if saving { BUSY_SAVING } else { BUSY_READING }),
        MailCode::TooLarge if err.field == Some(sieve::SCRIPT_FIELD) => {
            let mut e = crate::settings::Errors::default();
            e.add("rules", "script_too_large", SCRIPT_TOO_LARGE);
            AppError::validation(e.into_vec())
        }
        MailCode::TooLarge if saving && err.field.is_none() => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "rules",
                "too_many",
                format!("Use at most {MAX_RULES} rules."),
            );
            AppError::validation(e.into_vec())
        }
        MailCode::InvalidInput if saving && err.field == Some("filters.version") => {
            let mut e = crate::settings::Errors::default();
            e.add("version", "invalid", "Load the filters again, then save.");
            AppError::validation(e.into_vec())
        }
        // Anything else the engine refused as too large or invalid is about
        // what the server holds, not the request: the filter service failed.
        MailCode::TooLarge | MailCode::InvalidInput => AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::FilterServiceFailed,
            "The mail server's filter service (ManageSieve) holds something WeMailIt cannot use.",
        ),
        // The engine's message is written for clients: ManageSieve's own
        // wording, no server text.
        MailCode::Timeout => AppError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::FilterServiceFailed,
            err.message.clone(),
        ),
        MailCode::ConnectionFailed | MailCode::ServerRejected => AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::FilterServiceFailed,
            err.message.clone(),
        ),
        // Not found; no saved password (the mail password, not the filter
        // service's: no session is ended for it); internal.
        _ => mail_error(err),
    }
}

/// Your filter rules of one mail account, read from its mail server.
///
/// A server without a filter service (`unavailable`) and one that refuses
/// the sign-in for filters (`sign_in_refused`) are answered with `200` and
/// that `status`. When the active script was made elsewhere (SOGo, a script
/// editor), it is returned read-only in `madeElsewhere` and `editable` is
/// false.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/filters",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "The filters, or why they cannot be read", body = FiltersView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`: no password is saved for the account", body = ApiError),
        (status = 429, description = "`rate_limited` (30 filter requests a minute), or `mail_busy`", body = ApiError),
        (status = 502, description = "`filter_service_failed`: the filter service could not be reached securely or answered unexpectedly", body = ApiError),
        (status = 504, description = "`filter_service_failed`: the filter service did not answer in time", body = ApiError),
    )
)]
pub async fn get_filters(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<FiltersView>> {
    mail.count_filters()?;
    let id = AccountId(parse_id(&account)?);
    let filters = mail
        .mail()
        .filters(id)
        .await
        .map_err(|e| filters_error(&e, false))?;
    Ok(Json(FiltersView::of(id, filters)))
}

/// Saves your filter rules of one mail account: the whole list, in order.
///
/// Read, compare, write: when the rules on the server are not the `version`
/// loaded, nothing is saved (`changed_elsewhere`). Rules made elsewhere are
/// never changed (`read_only`). The version before is kept on the server as
/// `wemailit-previous`; no script is ever deleted. Refusals by the mail
/// server are outcomes (`200`), never its text.
#[utoipa::path(
    put,
    path = "/mail/accounts/{accountId}/filters",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    request_body = FiltersSaveRequest,
    responses(
        (status = 200, description = "Saved, or why not (see `outcome`)", body = FiltersSaveResult),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 1 MiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: a rule is invalid (`rules[0].conditions[1]` …, code such as `bad_address`, `too_long`, `too_many_conditions`, `too_many_actions` or `too_many_forwards`), more than 500 rules (`rules`, `too_many`), rules whose script would be too large (`rules`, `script_too_large`), or a `version` WeMailIt never gave; nothing was saved (and, except for more forwards than the server's `MAXREDIRECTS`, nothing was connected to). Or `mail_authentication_failed`: no password is saved for the account", body = ApiError),
        (status = 429, description = "`rate_limited` (30 filter requests a minute), or `mail_busy` (another save of this account runs, or too many connections to mail servers are open)", body = ApiError),
        (status = 502, description = "`filter_service_failed`: the filter service could not be reached securely, refused a request, answered unexpectedly or holds something WeMailIt cannot use. Before the new rules were stored nothing was saved; after (rarely) they may be stored but not yet active: load the filters again", body = ApiError),
        (status = 504, description = "`filter_service_failed`: the filter service did not answer in time (load the filters again to see whether the save finished)", body = ApiError),
    )
)]
pub async fn put_filters(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_filters()?;
    let id = AccountId(parse_id(&account)?);
    // Another person's account (or one this sign-in does not open) is the
    // same `404` as a missing one, before the body is looked at.
    let host = mail
        .mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == id)
        .map(|a| a.config.imap.host.trim().to_owned())
        .ok_or_else(not_found)?;
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let declared = super::send::content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(MAX_FILTERS_BODY_BYTES).unwrap_or(u64::MAX)) {
        return Err(payload_too_large());
    }
    let bytes = match super::send::read_body(body, MAX_FILTERS_BODY_BYTES, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    // Only a JSON object: serde would also read a struct from an array.
    let _: serde_json::Map<String, serde_json::Value> = parse_json(&bytes)?;
    let request: FiltersSaveRequest = parse_json(&bytes)?;
    drop(bytes);
    let mut e = crate::settings::Errors::default();
    if request.rules.len() > MAX_RULES {
        e.add(
            "rules",
            "too_many",
            format!("Use at most {MAX_RULES} rules."),
        );
    }
    if request.version.is_empty() || request.version.chars().count() > MAX_VERSION_CHARS {
        e.add("version", "invalid", "Load the filters again, then save.");
    }
    if !e.is_empty() {
        return Err(AppError::validation(e.into_vec()));
    }
    let rules: Vec<sieve::Rule> = request.rules.into_iter().map(Into::into).collect();
    if let Err(problems) = sieve::validate_rules(&rules) {
        return Err(invalid_rules(&problems));
    }
    let saving = rules.clone();
    let outcome = mail
        .mail()
        .save_filters(
            id,
            FiltersSave {
                version: request.version,
                rules,
            },
        )
        .await
        .map_err(|e| filters_error(&e, true))?;
    let result = match outcome {
        SaveOutcome::Saved {
            filters,
            warnings,
            replaced,
            ..
        } => {
            // The rules are saved: a failure to record them is logged, not
            // answered as a failed save.
            let changes = forward_changes(&replaced, &saving);
            if let Err(err) = mail.audit_filter_forwards(id, changes).await {
                tracing::error!(error = ?err, "recording the forwards of a filter save failed");
            }
            FiltersSaveResult {
                filters: Some(FiltersView::ready(id, host, filters)),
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
    };
    Ok(Json(result).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> FilterRule {
        serde_json::from_value(serde_json::json!({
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
        }))
        .unwrap()
    }

    /// The wire form is the engine's own, field for field, both ways.
    #[test]
    fn rules_cross_the_wire_unchanged() {
        let wire = sample();
        let rule: sieve::Rule = wire.clone().into();
        assert_eq!(
            serde_json::to_value(&rule).unwrap(),
            serde_json::to_value(&wire).unwrap()
        );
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
        assert!(serde_json::from_str::<FilterAction>(r#"{"action":"discard"}"#).is_err());
        assert!(serde_json::from_str::<FiltersSaveRequest>(
            r#"{"version":"none","rules":[],"accountId":"2"}"#
        )
        .is_err());
    }

    fn forwarding(id: &str, address: &str, enabled: bool) -> sieve::Rule {
        let mut rule: sieve::Rule = sample().into();
        rule.id = id.into();
        rule.enabled = enabled;
        rule.actions = vec![sieve::Action::ForwardTo {
            address: address.into(),
        }];
        rule
    }

    #[test]
    fn forward_changes_name_what_was_switched_on_or_off() {
        let kinds = |before: &[sieve::Rule], after: &[sieve::Rule]| {
            forward_changes(before, after)
                .into_iter()
                .map(|c| (c.action(), c.rule, c.address, c.change, c.previous_address))
                .collect::<Vec<_>>()
        };
        let a = forwarding("a", "a@x.example", true);
        // Unchanged: nothing.
        assert_eq!(
            kinds(std::slice::from_ref(&a), std::slice::from_ref(&a)),
            Vec::new()
        );
        // New.
        assert_eq!(
            kinds(&[], std::slice::from_ref(&a)),
            [(
                "mail.filter_forward_added",
                "a".into(),
                "a@x.example".into(),
                "new",
                None
            )]
        );
        // Address changed.
        let moved = forwarding("a", "b@y.example", true);
        assert_eq!(
            kinds(std::slice::from_ref(&a), &[moved]),
            [(
                "mail.filter_forward_added",
                "a".into(),
                "b@y.example".into(),
                "address_changed",
                Some("a@x.example".into())
            )]
        );
        // Switched on and off.
        let off = forwarding("a", "a@x.example", false);
        assert_eq!(
            kinds(std::slice::from_ref(&off), std::slice::from_ref(&a)),
            [(
                "mail.filter_forward_added",
                "a".into(),
                "a@x.example".into(),
                "switched_on",
                None
            )]
        );
        assert_eq!(
            kinds(std::slice::from_ref(&a), std::slice::from_ref(&off)),
            [(
                "mail.filter_forward_removed",
                "a".into(),
                "a@x.example".into(),
                "switched_off",
                None
            )]
        );
        // Removed (the rule, or its forward), and an off rule removed: only
        // the live forward counts.
        let mut no_forward = a.clone();
        no_forward.actions = vec![sieve::Action::Flag];
        assert_eq!(kinds(std::slice::from_ref(&a), &[no_forward]).len(), 1);
        assert_eq!(kinds(std::slice::from_ref(&a), &[])[0].3, "removed");
        assert_eq!(kinds(&[off], &[]), Vec::new());
    }

    #[test]
    fn problems_name_the_field_and_never_the_value() {
        let mut rule: sieve::Rule = sample().into();
        rule.actions = vec![sieve::Action::ForwardTo {
            address: "not an address <secret>".into(),
        }];
        let problems = sieve::validate_rules(&[rule]).unwrap_err();
        let AppError::Api { status, body } = invalid_rules(&problems) else {
            panic!("not an API error");
        };
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields = body.fields.unwrap();
        assert_eq!(fields[0].field, "rules[0].actions[0]");
        assert_eq!(fields[0].code, "bad_address");
        assert!(!serde_json::to_string(&fields).unwrap().contains("secret"));
    }
}
