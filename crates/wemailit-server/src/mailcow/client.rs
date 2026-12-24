//! What WeMailIt may ask Mailcow, and how it reads the answers.
//!
//! **Every request is one of the fixed routes below.** [`Read`] names the `get`
//! routes, [`Write`] the `add` and `edit` routes WeMailIt uses; there is no
//! variant for any `delete/...` route, and nothing else builds a path, so this
//! module cannot ask Mailcow to delete anything (mailboxes, aliases, domains,
//! app passwords, quarantined or queued mail). Request data never chooses a host
//! or a route: values from a request go only into percent-encoded path segments
//! of these templates ([`segment`]) after validation ([`valid_mailbox`]), or into
//! the JSON body.
//!
//! Never asked: `edit/quarantine` (a partial call switches the quarantine off),
//! `get/postcat` and the message (`msg`) of a quarantined item beyond reading it
//! away (bodies are never kept), `get/status/host/ip` (it makes Mailcow contact
//! mailcow.email), `edit/mailq` with `super_delete`, and `protocol_access` (it
//! turns off every protocol not named).
//!
//! Answers (see the facts in docs/development.md, Mailcow Control):
//!
//! - reads are JSON; an empty list may be `{}` or `[]`;
//! - write answers are HTTP 200 **even when refused**: a list of `{type, msg}`
//!   (or one such object). Any `danger` or `error` item means refused; success
//!   is decided only from the content ([`parse_write`]);
//! - 401 is a refused key (`authentication failed`, or `api access denied for
//!   ip ...` when the address is not allowed), 403 on a write a read-only key.

use serde::Deserialize;
use serde_json::{json, Value};

/// Largest answer read for lists (every mailbox with its details can be large).
pub const MAX_LIST_BYTES: usize = 8 * 1024 * 1024;
/// Largest answer read for one quarantined item (it carries the whole message;
/// a larger one is shown without reasons).
pub const MAX_QUARANTINE_ITEM_BYTES: usize = 4 * 1024 * 1024;
/// Largest answer read for a write or a small read.
pub const MAX_SMALL_BYTES: usize = 256 * 1024;
/// Log lines read per log.
pub const LOG_LINES: u32 = 100;
/// Quarantined items whose reasons are read on one page view.
pub const QUARANTINE_REASONS_READ: usize = 25;

/// A `get` route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// `get/status/version`.
    Version,
    /// `get/domain/all`.
    Domains,
    /// `get/alias-domain/all`.
    AliasDomains,
    /// `get/mailbox/all`.
    Mailboxes,
    /// `get/mailbox/{address}`.
    Mailbox(String),
    /// `get/alias/all`.
    Aliases,
    /// `get/app-passwd/all/{mailbox}`.
    AppPasswords(String),
    /// `get/quarantine/all`.
    Quarantine,
    /// `get/quarantine/{id}`: the item with its whole message; only the reasons
    /// are kept.
    QuarantineItem(i64),
    /// `get/mailq/all`.
    MailQueue,
    /// `get/logs/{kind}/{LOG_LINES}`.
    Logs(LogKind),
    /// `get/dkim/{domain}`: only the key length and selector are kept
    /// ([`dkim_summary`]).
    Dkim(String),
}

impl Read {
    /// The request path (percent-encoded).
    pub fn path(&self) -> String {
        match self {
            Self::Version => "/api/v1/get/status/version".to_owned(),
            Self::Domains => "/api/v1/get/domain/all".to_owned(),
            Self::AliasDomains => "/api/v1/get/alias-domain/all".to_owned(),
            Self::Mailboxes => "/api/v1/get/mailbox/all".to_owned(),
            Self::Mailbox(a) => format!("/api/v1/get/mailbox/{}", segment(a)),
            Self::Aliases => "/api/v1/get/alias/all".to_owned(),
            Self::AppPasswords(m) => format!("/api/v1/get/app-passwd/all/{}", segment(m)),
            Self::Quarantine => "/api/v1/get/quarantine/all".to_owned(),
            Self::QuarantineItem(id) => format!("/api/v1/get/quarantine/{id}"),
            Self::MailQueue => "/api/v1/get/mailq/all".to_owned(),
            Self::Logs(kind) => format!("/api/v1/get/logs/{}/{LOG_LINES}", kind.route()),
            Self::Dkim(d) => format!("/api/v1/get/dkim/{}", segment(d)),
        }
    }

    /// The most bytes read for the answer.
    pub fn max_bytes(&self) -> usize {
        match self {
            Self::Version | Self::Dkim(_) => MAX_SMALL_BYTES,
            Self::QuarantineItem(_) => MAX_QUARANTINE_ITEM_BYTES,
            _ => MAX_LIST_BYTES,
        }
    }
}

/// An `add` or `edit` route. There is no delete route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// `add/mailbox`.
    AddMailbox,
    /// `edit/mailbox`.
    EditMailbox,
    /// `add/alias`.
    AddAlias,
    /// `edit/alias`.
    EditAlias,
    /// `add/app-passwd`.
    AddAppPassword,
    /// `edit/app-passwd`.
    EditAppPassword,
    /// `edit/qitem` (release).
    EditQuarantineItem,
    /// `edit/mailq` (`deliver`, `flush`).
    EditMailQueue,
    /// `edit/wemailit-key-check`: a category Mailcow does not have, with no
    /// items. A read-only key is refused (403) before the category is looked at;
    /// a read-write key gets 404 `route not found`. Nothing runs in Mailcow.
    KeyCheck,
}

impl Write {
    /// The request path.
    pub fn path(self) -> &'static str {
        match self {
            Self::AddMailbox => "/api/v1/add/mailbox",
            Self::EditMailbox => "/api/v1/edit/mailbox",
            Self::AddAlias => "/api/v1/add/alias",
            Self::EditAlias => "/api/v1/edit/alias",
            Self::AddAppPassword => "/api/v1/add/app-passwd",
            Self::EditAppPassword => "/api/v1/edit/app-passwd",
            Self::EditQuarantineItem => "/api/v1/edit/qitem",
            Self::EditMailQueue => "/api/v1/edit/mailq",
            Self::KeyCheck => "/api/v1/edit/wemailit-key-check",
        }
    }
}

/// The logs shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    /// Postfix: sending and receiving.
    Postfix,
    /// Dovecot: sign-in and mailboxes.
    Dovecot,
    /// The spam filter's history (`rspamd-history`).
    SpamFilter,
    /// Mailcow's API log.
    Api,
}

impl LogKind {
    fn route(self) -> &'static str {
        match self {
            Self::Postfix => "postfix",
            Self::Dovecot => "dovecot",
            Self::SpamFilter => "rspamd-history",
            Self::Api => "api",
        }
    }
}

/// Percent-encodes one path segment: everything but `A-Z a-z 0-9 - . _ ~ @`.
pub fn segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'@') {
            out.push(char::from(b));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0F)]));
        }
    }
    out
}

/// Whether `address` is a mailbox or alias address WeMailIt sends to Mailcow:
/// `local@domain`, at most 254 characters, the local part from
/// `A-Z a-z 0-9 . _ % + -` (at most 64), the domain lowercase labels of
/// `a-z 0-9 -`. No `/`, spaces or control characters ever reach a path.
pub fn valid_mailbox(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    address.len() <= 254
        && !local.is_empty()
        && local.len() <= 64
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-'))
        && valid_domain(domain)
}

/// Whether `address` may be an alias target. Targets go only into a request
/// body (never a path), so the local part may use any character an email
/// address allows without quoting (`o'neil`, `a/b`), except the comma that
/// separates targets. At most 254 characters.
pub fn valid_target(address: &str) -> bool {
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    address.len() <= 254
        && !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b))
        && valid_domain(domain)
}

/// A lowercase domain name of at least two labels.
pub fn valid_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && domain.len() <= 253
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// A mailbox or alias address as WeMailIt compares and sends it: trimmed, the
/// domain in lower case.
pub fn normalise_address(typed: &str) -> String {
    let t = typed.trim();
    match t.rsplit_once('@') {
        Some((local, domain)) => format!("{local}@{}", domain.to_ascii_lowercase()),
        None => t.to_owned(),
    }
}

/// Whether two addresses name the same mailbox when matching a Mailcow
/// mailbox to a WeMailIt person: compared without case, the local part too.
/// Mailcow's database compares usernames without case and WeMailIt keeps
/// addresses in lower case, so a mailbox Mailcow lists as `John@example.com`
/// is the person `john@example.com`.
pub fn same_mailbox(a: &str, b: &str) -> bool {
    normalise_address(a).eq_ignore_ascii_case(&normalise_address(b))
}

/// [`same_mailbox`], with each domain compared in its ASCII (punycode) form
/// after IDNA conversion, so `dana@bücher.example` and
/// `dana@xn--bcher-kva.example` are the same mailbox. A domain IDNA refuses is
/// compared as written. For refusing the administrator's own mailbox, where a
/// match must not be missed.
pub fn same_mailbox_any_form(a: &str, b: &str) -> bool {
    same_mailbox(a, b) || mailbox_key(a) == mailbox_key(b)
}

/// The form in which two addresses of the same mailbox are equal
/// ([`same_mailbox_any_form`]), to look many up in a map.
pub fn mailbox_key(address: &str) -> String {
    let t = address.trim();
    match t.rsplit_once('@') {
        Some((local, domain)) => {
            let domain = match url::Host::parse(domain) {
                Ok(url::Host::Domain(d)) => d,
                _ => domain.to_lowercase(),
            };
            format!("{}@{domain}", local.to_lowercase())
        }
        None => t.to_lowercase(),
    }
}

// ---------------------------------------------------------------------------
// Write bodies
// ---------------------------------------------------------------------------

/// `edit/mailbox` setting `active` (1 allowed, 2 sign-in blocked, 0 off).
pub fn mailbox_active(address: &str, active: u8) -> Value {
    json!({ "items": [address], "attr": { "active": active } })
}

/// The unknown-category probe body.
pub fn key_check() -> Value {
    json!({ "items": [], "attr": {} })
}

// ---------------------------------------------------------------------------
// Answers
// ---------------------------------------------------------------------------

/// What a write answer says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Mailcow made the change.
    Done,
    /// Mailcow refused it (`danger` or `error`); nothing was changed, or (for
    /// several items) not everything.
    Refused(Refusal),
}

/// Mailcow's reason for refusing, in WeMailIt's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Mailcow's message key (`object_exists`), cleaned: only `a-z 0-9 _`, at
    /// most 64 characters. Recorded in the audit log.
    pub key: String,
    /// Plain words for the administrator.
    pub text: String,
}

/// The answer is not one Mailcow gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadAnswer;

/// Decides a write from the answer's content (HTTP 200 also for refusals).
///
/// # Errors
///
/// [`BadAnswer`] when the body is not a Mailcow write answer.
pub fn parse_write(body: &[u8]) -> Result<WriteOutcome, BadAnswer> {
    let value: Value = serde_json::from_slice(body).map_err(|_| BadAnswer)?;
    let items: Vec<&Value> = match &value {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![&value],
        _ => return Err(BadAnswer),
    };
    if items.is_empty() {
        return Err(BadAnswer);
    }
    let mut any_success = false;
    for item in &items {
        let kind = item.get("type").and_then(Value::as_str).ok_or(BadAnswer)?;
        match kind {
            "danger" | "error" => return Ok(WriteOutcome::Refused(refusal(item.get("msg")))),
            "success" => any_success = true,
            "info" | "warning" => {}
            _ => return Err(BadAnswer),
        }
    }
    if any_success {
        Ok(WriteOutcome::Done)
    } else {
        // Only warnings or notes: Mailcow said neither that it made the change
        // nor that it refused it, so the outcome is not known.
        Err(BadAnswer)
    }
}

/// Whether a 403 answer is Mailcow's refusal of a read-only key
/// (`API read/write access denied`); other 403 answers (a pending setup, a
/// proxy) say nothing about the key.
pub fn is_read_only_refusal(body: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let msg = match value.get("msg") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };
    msg.trim()
        .eq_ignore_ascii_case("API read/write access denied")
}

/// A request Mailcow did not accept (an HTTP 4xx other than 401 and a key's
/// 403): its words for the administrator. Nothing was changed.
pub fn not_accepted(status: u16) -> Refusal {
    Refusal {
        key: format!("http_{status}"),
        text: format!("Mailcow did not accept the request (HTTP {status})."),
    }
}

/// Mailcow's message key (the first element when `msg` is a list), cleaned.
fn message_key(msg: Option<&Value>) -> String {
    let raw = match msg {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Array(a)) => a.first().and_then(Value::as_str).unwrap_or_default(),
        _ => "",
    };
    let key: String = raw
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ' ')
        .map(|c| if c == ' ' { '_' } else { c })
        .take(64)
        .collect();
    if key.is_empty() {
        "unknown".to_owned()
    } else {
        key
    }
}

fn refusal(msg: Option<&Value>) -> Refusal {
    let key = message_key(msg);
    let text = match key.as_str() {
        "object_exists" | "alias_exists" | "is_alias" | "is_alias_or_mailbox" | "is_mailbox" => {
            "That address already exists in Mailcow."
        }
        "mailbox_quota_exceeded"
        | "mailbox_quota_left_exceeded"
        | "mailbox_quota_exceeds_domain_quota" => "The quota is more than the domain has left.",
        "max_mailbox_exceeded" => "The domain has no mailboxes left.",
        "max_alias_exceeded" => "The domain has no aliases left.",
        "password_complexity" | "password_mismatch" | "password_empty" => {
            "Mailcow's password rules refused the password."
        }
        "domain_not_found" | "domain_invalid" => "Mailcow does not know that domain.",
        "access_denied" => "Mailcow refused the change for this key.",
        "goto_invalid" | "goto_empty" => "Mailcow refused one of the target addresses.",
        "alias_invalid" | "mailbox_invalid" => "Mailcow refused the address.",
        "quota_not_0_not_numeric" => "Mailcow refused the quota.",
        "cannot_add_edit_delete_item" | "cannot_add_edit_item" => {
            "Mailcow could not make the change."
        }
        _ => "Mailcow refused the change.",
    };
    Refusal {
        key,
        text: text.to_owned(),
    }
}

/// Which refusal a 401 is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyRefusal {
    /// `authentication failed`: an unknown, inactive or mistyped key.
    WrongKey,
    /// `api access denied for ip ...`: the key does not allow WeMailIt's address.
    AddressNotAllowed,
}

impl KeyRefusal {
    /// Every refusal (the `CHECK` list of `mailcow_control.key_refused_reason`).
    pub const ALL: [Self; 2] = [Self::WrongKey, Self::AddressNotAllowed];

    /// Reads a 401 body.
    pub fn of(body: &[u8]) -> Self {
        let msg = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("msg").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        if msg.starts_with("api access denied for ip") {
            Self::AddressNotAllowed
        } else {
            Self::WrongKey
        }
    }

    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WrongKey => "wrong_key",
            Self::AddressNotAllowed => "address_not_allowed",
        }
    }

    /// The stored value read back.
    pub fn parse(s: &str) -> Self {
        if s == "address_not_allowed" {
            Self::AddressNotAllowed
        } else {
            Self::WrongKey
        }
    }
}

// ---------------------------------------------------------------------------
// Read models
// ---------------------------------------------------------------------------

/// A whole number from a float Mailcow sent (a quota as `5368709120.0`): the
/// fraction is dropped, out-of-range values saturate, NaN is 0.
#[allow(clippy::cast_possible_truncation)] // on purpose, as documented
fn whole(f: f64) -> i64 {
    f as i64
}

/// A number Mailcow may send as a number or a numeric string.
pub fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(whole)),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .ok()
            .or_else(|| s.trim().parse::<f64>().ok().map(whole)),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn float(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Invisible formatting characters that can make text look like something else
/// (direction overrides and isolates, zero-width characters, the byte order
/// mark, the soft hyphen).
pub(crate) fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn text(v: Option<&Value>, max: usize) -> String {
    let s = match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    s.chars()
        .filter(|c| !is_format(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

fn flag(v: Option<&Value>) -> Option<bool> {
    int(v).map(|n| n == 1)
}

/// The elements of a list answer; `{}` (Mailcow's empty list) and `null` are
/// empty; an object keyed by something is read as its values.
pub fn elements(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) if o.contains_key("type") && o.contains_key("msg") => Vec::new(),
        Value::Object(o) => o.values().filter(|v| v.is_object()).collect(),
        _ => Vec::new(),
    }
}

/// A mailbox's sign-in state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailboxState {
    /// `active: 1`.
    Allowed,
    /// `active: 2`: sign-in blocked, mail still accepted.
    SignInBlocked,
    /// `active: 0`: turned off, mail refused.
    TurnedOff,
}

impl MailboxState {
    /// From Mailcow's `active` value.
    pub fn of(active: i64) -> Option<Self> {
        match active {
            1 => Some(Self::Allowed),
            2 => Some(Self::SignInBlocked),
            0 => Some(Self::TurnedOff),
            _ => None,
        }
    }

    /// Mailcow's `active` value.
    pub fn active(self) -> u8 {
        match self {
            Self::Allowed => 1,
            Self::SignInBlocked => 2,
            Self::TurnedOff => 0,
        }
    }
}

/// Per-protocol access of a mailbox. `None`: this Mailcow does not report it
/// (`ActiveSync` and CalDAV/CardDAV before 2026-01).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct Protocols {
    /// IMAP.
    pub imap: Option<bool>,
    /// POP3.
    pub pop3: Option<bool>,
    /// SMTP (sending).
    pub smtp: Option<bool>,
    /// Sieve (filters).
    pub sieve: Option<bool>,
    /// SOGo (webmail).
    pub sogo: Option<bool>,
    /// Exchange `ActiveSync`.
    pub eas: Option<bool>,
    /// CalDAV and CardDAV.
    pub dav: Option<bool>,
}

/// One mailbox as Mailcow reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mailbox {
    /// The address.
    pub address: String,
    /// The name.
    pub name: String,
    /// The domain.
    pub domain: String,
    /// The sign-in state.
    pub state: MailboxState,
    /// Quota in bytes (0: none).
    pub quota_bytes: i64,
    /// Used, in bytes.
    pub used_bytes: i64,
    /// Messages.
    pub messages: i64,
    /// Last sign-in per service (`imap`, `smtp`, `pop3`, `sogo`), Unix seconds.
    pub last_sign_in: Vec<(String, i64)>,
    /// Access by protocol.
    pub protocols: Protocols,
}

impl Mailbox {
    /// One element of `get/mailbox/...`, or `None` when it is not a mailbox.
    pub fn of(v: &Value) -> Option<Self> {
        let address = normalise_address(&text(v.get("username"), 254));
        if !valid_mailbox(&address) {
            return None;
        }
        let active = int(v.get("active_int")).or_else(|| int(v.get("active")))?;
        let attrs = v.get("attributes");
        let attr = |k: &str| flag(attrs.and_then(|a| a.get(k)));
        let mut last_sign_in = Vec::new();
        for service in ["imap", "smtp", "pop3", "sogo"] {
            if let Some(t) = int(v.get(format!("last_{service}_login").as_str())).filter(|t| *t > 0)
            {
                last_sign_in.push((service.to_owned(), t));
            }
        }
        Some(Self {
            domain: address
                .rsplit_once('@')
                .map_or_else(String::new, |(_, d)| d.to_owned()),
            address,
            name: text(v.get("name"), 200),
            state: MailboxState::of(active)?,
            quota_bytes: int(v.get("quota")).unwrap_or(0).max(0),
            used_bytes: int(v.get("quota_used")).unwrap_or(0).max(0),
            messages: int(v.get("messages")).unwrap_or(0).max(0),
            last_sign_in,
            protocols: Protocols {
                imap: attr("imap_access"),
                pop3: attr("pop3_access"),
                smtp: attr("smtp_access"),
                sieve: attr("sieve_access"),
                sogo: attr("sogo_access"),
                eas: attr("eas_access"),
                dav: attr("dav_access"),
            },
        })
    }
}

/// One domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    /// The name.
    pub name: String,
    /// On.
    pub active: bool,
    /// Mailboxes in it.
    pub mailboxes: i64,
    /// Most mailboxes.
    pub max_mailboxes: i64,
    /// Aliases in it.
    pub aliases: i64,
    /// Most aliases.
    pub max_aliases: i64,
    /// Bytes used by its mailboxes.
    pub used_bytes: i64,
    /// Bytes given to its mailboxes as quota.
    pub given_bytes: i64,
    /// Its total quota, bytes.
    pub max_bytes: i64,
    /// The default mailbox quota, bytes.
    pub default_mailbox_bytes: i64,
}

impl Domain {
    /// One element of `get/domain/all`.
    pub fn of(v: &Value) -> Option<Self> {
        let name = text(v.get("domain_name"), 253).to_ascii_lowercase();
        if !valid_domain(&name) {
            return None;
        }
        let n = |k: &str| int(v.get(k)).unwrap_or(0).max(0);
        Some(Self {
            name,
            active: flag(v.get("active_int"))
                .or_else(|| flag(v.get("active")))
                .unwrap_or(false),
            mailboxes: n("mboxes_in_domain"),
            max_mailboxes: n("max_num_mboxes_for_domain"),
            aliases: n("aliases_in_domain"),
            max_aliases: n("max_num_aliases_for_domain"),
            used_bytes: n("bytes_total"),
            given_bytes: n("quota_used_in_domain"),
            max_bytes: n("max_quota_for_domain"),
            default_mailbox_bytes: n("def_quota_for_mbox"),
        })
    }
}

/// One domain alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasDomain {
    /// The alias domain.
    pub alias_domain: String,
    /// Where its mail goes.
    pub target_domain: String,
    /// On.
    pub active: bool,
}

impl AliasDomain {
    /// One element of `get/alias-domain/all`.
    pub fn of(v: &Value) -> Option<Self> {
        let alias_domain = text(v.get("alias_domain"), 253).to_ascii_lowercase();
        let target_domain = text(v.get("target_domain"), 253).to_ascii_lowercase();
        (valid_domain(&alias_domain) && valid_domain(&target_domain)).then(|| Self {
            alias_domain,
            target_domain,
            active: flag(v.get("active_int"))
                .or_else(|| flag(v.get("active")))
                .unwrap_or(false),
        })
    }
}

/// Mailcow's special targets: an alias that discards mail, or one that trains
/// the spam filter. Its flag must be sent again on every edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpecialTarget {
    /// `null@localhost`: mail is discarded.
    Discard,
    /// `spam@localhost`: learned as spam.
    LearnSpam,
    /// `ham@localhost`: learned as not spam.
    LearnHam,
}

impl SpecialTarget {
    fn of(goto: &str) -> Option<Self> {
        match goto {
            "null@localhost" => Some(Self::Discard),
            "spam@localhost" => Some(Self::LearnSpam),
            "ham@localhost" => Some(Self::LearnHam),
            _ => None,
        }
    }

    /// The `goto_*` flag that keeps it.
    pub fn flag(self) -> &'static str {
        match self {
            Self::Discard => "goto_null",
            Self::LearnSpam => "goto_spam",
            Self::LearnHam => "goto_ham",
        }
    }
}

/// One alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    /// Mailcow's id.
    pub id: i64,
    /// The address.
    pub address: String,
    /// Where its mail goes (ordinary targets).
    pub goto: Vec<String>,
    /// A special target instead.
    pub special: Option<SpecialTarget>,
    /// On.
    pub active: bool,
    /// `goto` was read exactly as Mailcow has it (a plain string, or absent),
    /// so it can be sent back unchanged. When `false`, WeMailIt changes nothing
    /// of this alias's targets or state.
    pub goto_whole: bool,
}

impl Alias {
    /// One element of `get/alias/all`. Catch-all aliases (`@domain`) are read too.
    /// The targets are read without a length limit (the whole answer is limited
    /// to [`MAX_LIST_BYTES`]), so a long list is never cut.
    pub fn of(v: &Value) -> Option<Self> {
        let id = int(v.get("id"))?;
        let address = normalise_address(&text(v.get("address"), 254));
        if address.is_empty() || address.chars().any(|c| c.is_whitespace() || c == '/') {
            return None;
        }
        let goto_whole = match v.get("goto") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => !s.chars().any(|c| c.is_control() || is_format(c)),
            Some(_) => false,
        };
        let goto_raw = text(v.get("goto"), usize::MAX);
        let mut special = None;
        let mut goto = Vec::new();
        for t in goto_raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            match SpecialTarget::of(t) {
                Some(s) => special = Some(s),
                None => goto.push(t.to_owned()),
            }
        }
        Some(Self {
            id,
            address,
            goto,
            special,
            active: flag(v.get("active_int"))
                .or_else(|| flag(v.get("active")))
                .unwrap_or(false),
            goto_whole,
        })
    }
}

/// App password protocols (no SOGo: Mailcow has none for app passwords).
pub const APP_PASSWORD_PROTOCOLS: [&str; 6] = [
    "imap_access",
    "smtp_access",
    "dav_access",
    "eas_access",
    "pop3_access",
    "sieve_access",
];

/// One app password (never its hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPassword {
    /// Mailcow's id.
    pub id: i64,
    /// The name.
    pub name: String,
    /// Protocols it may be used for (`imap_access` ...).
    pub protocols: Vec<String>,
    /// When it was made, as Mailcow writes it.
    pub created: String,
    /// On.
    pub active: bool,
    /// `name` was read exactly as Mailcow has it, so it can be sent back
    /// unchanged (an edit must send the name). When `false`, WeMailIt does not
    /// turn it off or on.
    pub name_whole: bool,
}

impl AppPassword {
    /// One element of `get/app-passwd/all/{mailbox}`. The `password` field (the
    /// hash) is never read.
    pub fn of(v: &Value) -> Option<Self> {
        let name = text(v.get("name"), 200);
        let name_whole = match v.get("name") {
            Some(Value::String(s)) => *s == name,
            None | Some(Value::Null) => true,
            Some(_) => false,
        };
        Some(Self {
            id: int(v.get("id"))?,
            name,
            name_whole,
            protocols: APP_PASSWORD_PROTOCOLS
                .iter()
                .filter(|p| flag(v.get(**p)) == Some(true))
                .map(|p| (*p).to_owned())
                .collect(),
            created: text(v.get("created"), 40),
            active: flag(v.get("active_int"))
                .or_else(|| flag(v.get("active")))
                .unwrap_or(false),
        })
    }
}

/// One quarantined message: who, what and the score, never its text.
#[derive(Debug, Clone, PartialEq)]
pub struct QuarantineItem {
    /// Mailcow's id.
    pub id: i64,
    /// The sender.
    pub sender: String,
    /// The recipient.
    pub recipient: String,
    /// The subject.
    pub subject: String,
    /// The spam score.
    pub score: Option<f64>,
    /// What the filter did (`reject`, `add header` ...).
    pub action: String,
    /// A virus was found.
    pub virus: bool,
    /// When it was held, Unix seconds.
    pub created: i64,
}

impl QuarantineItem {
    /// One element of `get/quarantine/all`.
    pub fn of(v: &Value) -> Option<Self> {
        Some(Self {
            id: int(v.get("id"))?,
            sender: text(v.get("sender"), 254),
            recipient: text(v.get("rcpt"), 254),
            subject: text(v.get("subject"), 300),
            score: float(v.get("score")),
            action: text(v.get("action"), 40),
            virus: flag(v.get("virus_flag")).unwrap_or(false),
            created: int(v.get("created")).unwrap_or(0),
        })
    }
}

/// A spam filter reason (Rspamd symbol) with its score.
#[derive(Debug, Clone, PartialEq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    /// The rule's name.
    pub name: String,
    /// Its score.
    pub score: f64,
}

/// Only the fields WeMailIt keeps of `get/quarantine/{id}`. Every other field,
/// the message (`msg`) above all, is skipped by the parser and never held.
#[derive(Deserialize)]
struct QuarantineDetail {
    #[serde(default)]
    symbols: Option<Value>,
}

/// The reasons of one quarantined item (the highest scores first, at most 5),
/// read from `get/quarantine/{id}` without keeping the message.
pub fn quarantine_reasons(body: &[u8]) -> Vec<Reason> {
    let Ok(detail) = serde_json::from_slice::<QuarantineDetail>(body) else {
        return Vec::new();
    };
    let symbols = match detail.symbols {
        Some(Value::String(s)) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
        Some(v) => v,
        None => Value::Null,
    };
    let mut reasons: Vec<Reason> = match &symbols {
        Value::Object(o) => o
            .iter()
            .map(|(name, v)| Reason {
                name: clean_symbol(v.get("name").and_then(Value::as_str).unwrap_or(name)),
                score: float(v.get("score").or_else(|| v.get("metric_score"))).unwrap_or(0.0),
            })
            .collect(),
        Value::Array(a) => a
            .iter()
            .filter_map(|v| {
                Some(Reason {
                    name: clean_symbol(v.get("name").and_then(Value::as_str)?),
                    score: float(v.get("score")).unwrap_or(0.0),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    reasons.retain(|r| !r.name.is_empty() && r.score > 0.0);
    reasons.sort_by(|a, b| b.score.total_cmp(&a.score));
    reasons.truncate(5);
    reasons
}

fn clean_symbol(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect()
}

/// Only the fields WeMailIt keeps of `get/dkim/{domain}`; anything else in the
/// answer (a private key, should a Mailcow send one) is skipped by the parser.
#[derive(Deserialize)]
struct DkimDetail {
    #[serde(default)]
    length: Option<Value>,
    #[serde(default)]
    dkim_selector: Option<Value>,
}

/// The DKIM key of a domain in words: "2048-bit key, selector "dkim"", or
/// `None` when the domain has none.
pub fn dkim_summary(body: &[u8]) -> Option<String> {
    let detail = serde_json::from_slice::<DkimDetail>(body).ok()?;
    let length = int(detail.length.as_ref())?;
    let selector: String = text(detail.dkim_selector.as_ref(), 63)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    Some(if selector.is_empty() {
        format!("{length}-bit key")
    } else {
        format!("{length}-bit key, selector \"{selector}\"")
    })
}

/// One message waiting in the mail queue (never its text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    /// Postfix's queue id (hex).
    pub queue_id: String,
    /// Which queue (`deferred`, `active`, `hold` ...).
    pub queue_name: String,
    /// When it arrived, Unix seconds.
    pub arrival: i64,
    /// Bytes.
    pub size: i64,
    /// The sender.
    pub sender: String,
    /// Recipients with the reason they wait: `(address, reason)`.
    pub recipients: Vec<(String, String)>,
}

/// Whether a queue id is one Postfix makes (Mailcow accepts only `[0-9a-fA-F]+`).
pub fn valid_queue_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl QueueItem {
    /// One element of `get/mailq/all`.
    pub fn of(v: &Value) -> Option<Self> {
        let queue_id = text(v.get("queue_id"), 32);
        if !valid_queue_id(&queue_id) {
            return None;
        }
        let recipients = match v.get("recipients") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|r| match r {
                    Value::String(s) => Some(split_recipient(s)),
                    Value::Object(o) => Some((
                        text(o.get("address"), 254),
                        text(o.get("delay_reason"), 300),
                    )),
                    _ => None,
                })
                .take(20)
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            queue_id,
            queue_name: text(v.get("queue_name"), 20),
            arrival: int(v.get("arrival_time")).unwrap_or(0),
            size: int(v.get("message_size")).unwrap_or(0),
            sender: text(v.get("sender"), 254),
            recipients,
        })
    }
}

/// "address (reason)" as Mailcow joins them.
fn split_recipient(s: &str) -> (String, String) {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match clean.split_once(" (") {
        Some((a, r)) => (
            a.trim().chars().take(254).collect(),
            r.trim_end_matches(')').chars().take(300).collect(),
        ),
        None => (clean.trim().chars().take(254).collect(), String::new()),
    }
}

/// How serious a log line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Ordinary.
    Info,
    /// A warning or a delay.
    Warning,
    /// An error or a refusal.
    Error,
}

/// One log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Unix seconds.
    pub time: i64,
    /// How serious.
    pub level: LogLevel,
    /// The text (control characters replaced, at most 1000 characters).
    pub text: String,
}

/// The lines of one log, newest first.
pub fn log_lines(kind: LogKind, value: &Value) -> Vec<LogLine> {
    elements(value)
        .into_iter()
        .map(|v| match kind {
            LogKind::Postfix | LogKind::Dovecot => {
                let priority = text(v.get("priority"), 20).to_ascii_lowercase();
                let program = text(v.get("program"), 60);
                let message = text(v.get("message"), 1000);
                LogLine {
                    time: int(v.get("time")).unwrap_or(0),
                    level: match priority.as_str() {
                        "err" | "error" | "crit" | "alert" | "emerg" => LogLevel::Error,
                        "warning" | "warn" | "notice" => LogLevel::Warning,
                        _ => LogLevel::Info,
                    },
                    text: if program.is_empty() {
                        message
                    } else {
                        format!("{program}: {message}")
                    },
                }
            }
            LogKind::SpamFilter => {
                let action = text(v.get("action"), 40);
                let sender = text(v.get("sender_smtp").or_else(|| v.get("sender_mime")), 254);
                let rcpt = match v.get("rcpt_smtp").or_else(|| v.get("rcpt_mime")) {
                    Some(Value::Array(a)) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .take(5)
                        .collect::<Vec<_>>()
                        .join(", "),
                    other => text(other, 254),
                };
                let score =
                    float(v.get("score")).map_or(String::new(), |s| format!(", score {s:.1}"));
                LogLine {
                    time: int(v.get("unix_time")).unwrap_or(0),
                    level: match action.as_str() {
                        "reject" => LogLevel::Error,
                        "no action" => LogLevel::Info,
                        _ => LogLevel::Warning,
                    },
                    text: format!("{action}: {sender} → {rcpt}{score}")
                        .chars()
                        .map(|c| if c.is_control() { ' ' } else { c })
                        .take(1000)
                        .collect(),
                }
            }
            LogKind::Api => {
                // `data` (the request's fields, passwords masked by Mailcow) is
                // never shown.
                let method = text(v.get("method"), 10);
                let uri = text(v.get("uri"), 300);
                let remote = text(v.get("remote"), 64);
                LogLine {
                    time: int(v.get("time")).unwrap_or(0),
                    level: LogLevel::Info,
                    text: format!("{method} {uri} from {remote}"),
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_mailbox_matches_every_form_of_its_domain() {
        assert!(same_mailbox_any_form(
            "dana@xn--bcher-kva.example",
            "Dana@Bücher.example"
        ));
        assert!(same_mailbox_any_form(
            "Dana@BÜCHER.example",
            "dana@xn--bcher-kva.example"
        ));
        assert!(same_mailbox_any_form(
            " dana@Example.com ",
            "DANA@example.com"
        ));
        assert!(!same_mailbox_any_form(
            "dana@xn--bcher-kva.example",
            "dana@bucher.example"
        ));
        assert!(!same_mailbox_any_form(
            "lee@example.com",
            "dana@example.com"
        ));
    }

    #[test]
    fn no_route_deletes() {
        for w in [
            Write::AddMailbox,
            Write::EditMailbox,
            Write::AddAlias,
            Write::EditAlias,
            Write::AddAppPassword,
            Write::EditAppPassword,
            Write::EditQuarantineItem,
            Write::EditMailQueue,
            Write::KeyCheck,
        ] {
            assert!(!w.path().contains("delete"), "{w:?}");
            assert!(w.path().starts_with("/api/v1/add/") || w.path().starts_with("/api/v1/edit/"));
        }
        let reads = [
            Read::Version,
            Read::Domains,
            Read::AliasDomains,
            Read::Mailboxes,
            Read::Mailbox("a@b.c".into()),
            Read::Aliases,
            Read::AppPasswords("a@b.c".into()),
            Read::Quarantine,
            Read::QuarantineItem(4),
            Read::MailQueue,
            Read::Logs(LogKind::Api),
        ];
        for r in reads {
            assert!(r.path().starts_with("/api/v1/get/"), "{r:?}");
            assert!(!r.path().contains("host/ip") && !r.path().contains("postcat"));
        }
    }

    #[test]
    fn segments_cannot_leave_the_template() {
        assert_eq!(segment("dana+x@example.com"), "dana%2Bx@example.com");
        assert_eq!(segment("../delete/mailbox"), "..%2Fdelete%2Fmailbox");
        assert_eq!(segment("a b?c#d"), "a%20b%3Fc%23d");
        assert!(!valid_mailbox("../x@example.com"));
        assert!(!valid_mailbox("a/b@example.com"));
        assert!(!valid_mailbox("a@b"));
        assert!(!valid_mailbox("a b@example.com"));
        assert!(valid_mailbox("dana.reyes+tag@example.com"));
        assert!(!valid_mailbox("dana@Example.com"));
        assert_eq!(normalise_address(" Dana@Example.COM "), "Dana@example.com");
    }

    #[test]
    fn writes_are_decided_by_content() {
        assert_eq!(
            parse_write(br#"[{"type":"success","log":[],"msg":["mailbox_modified","a@b.c"]}]"#),
            Ok(WriteOutcome::Done)
        );
        assert_eq!(
            parse_write(br#"{"type":"success","msg":"Task completed"}"#),
            Ok(WriteOutcome::Done)
        );
        let refused = parse_write(
            br#"[{"type":"danger","log":[],"msg":["mailbox_quota_left_exceeded","18432"]}]"#,
        )
        .unwrap();
        assert!(
            matches!(refused, WriteOutcome::Refused(r) if r.key == "mailbox_quota_left_exceeded")
        );
        // Partial success across items is a refusal.
        assert!(matches!(
            parse_write(
                br#"[{"type":"success","msg":"x"},{"type":"danger","msg":"access_denied"}]"#
            ),
            Ok(WriteOutcome::Refused(_))
        ));
        assert!(matches!(
            parse_write(br#"{"type":"error","msg":"Cannot add/edit/delete item"}"#),
            Ok(WriteOutcome::Refused(r)) if r.key == "cannot_addeditdelete_item" || r.key.starts_with("cannot")
        ));
        // Neither success nor refusal: not known.
        assert_eq!(
            parse_write(br#"[{"type":"warning","msg":"nothing"}]"#),
            Err(BadAnswer)
        );
        assert!(is_read_only_refusal(
            br#"{"type":"error","msg":"API read/write access denied"}"#
        ));
        assert!(!is_read_only_refusal(
            br#"{"type":"error","msg":"setup pending"}"#
        ));
        assert!(!is_read_only_refusal(b"<html>Forbidden</html>"));
        assert_eq!(parse_write(b"[]"), Err(BadAnswer));
        assert_eq!(parse_write(b"<html>"), Err(BadAnswer));
        assert_eq!(parse_write(br#"[{"type":"odd"}]"#), Err(BadAnswer));
    }

    #[test]
    fn key_refusals_are_told_apart() {
        assert_eq!(
            KeyRefusal::of(br#"{"type":"error","msg":"authentication failed"}"#),
            KeyRefusal::WrongKey
        );
        assert_eq!(
            KeyRefusal::of(br#"{"type":"error","msg":"api access denied for ip 192.0.2.10"}"#),
            KeyRefusal::AddressNotAllowed
        );
    }

    #[test]
    fn quarantine_reasons_keep_nothing_else() {
        let body = br#"{"id":4,"msg":"Subject: secret\r\n\r\nThe body text","qhash":"x",
            "symbols":"{\"PHISHING\":{\"score\":6.5},\"BAYES_SPAM\":{\"score\":3.1},\"R_SPF_ALLOW\":{\"score\":-0.2}}"}"#;
        let r = quarantine_reasons(body);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "PHISHING");
        assert!(format!("{r:?}").find("body text").is_none());
        let arr = br#"{"symbols":[{"name":"BULK","score":2.0}]}"#;
        assert_eq!(quarantine_reasons(arr)[0].name, "BULK");
    }

    #[test]
    fn reads_tolerate_mailcow_shapes() {
        assert_eq!(elements(&json!({})), Vec::<&Value>::new());
        let m = Mailbox::of(&json!({
            "username": "dana@example.com", "name": "Dana", "active": "2", "active_int": 2,
            "quota": 5_368_709_120_i64, "quota_used": "1024", "messages": 3,
            "last_imap_login": "1800000000",
            "attributes": { "imap_access": "1", "pop3_access": "0", "smtp_access": "1",
                            "sieve_access": "1", "sogo_access": "1" }
        }))
        .unwrap();
        assert_eq!(m.state, MailboxState::SignInBlocked);
        assert_eq!(m.used_bytes, 1024);
        assert_eq!(m.protocols.eas, None);
        assert_eq!(m.protocols.pop3, Some(false));
        let a = Alias::of(&json!({ "id": 3, "address": "spam@example.com",
                                   "goto": "spam@localhost", "active": 1 }))
        .unwrap();
        assert_eq!(a.special, Some(SpecialTarget::LearnSpam));
        assert_eq!(a.goto, Vec::<String>::new());
        let q = QueueItem::of(&json!({ "queue_id": "4A8F2C1", "queue_name": "deferred",
            "arrival_time": 1_800_000_000, "message_size": 100, "sender": "a@b.c",
            "recipients": ["x@y.z (connection timed out)"] }))
        .unwrap();
        assert_eq!(q.recipients[0].1, "connection timed out");
        assert!(QueueItem::of(&json!({ "queue_id": "ALL;rm" })).is_none());
    }

    #[test]
    fn text_from_mailcow_loses_invisible_direction_marks() {
        assert_eq!(
            text(Some(&json!("invoice\u{202E}fdp.exe\u{200B}")), 100),
            "invoicefdp.exe"
        );
        assert_eq!(text(Some(&json!("a\tb")), 100), "a b");
        // An alias whose targets carry such marks is not written back.
        let a = Alias::of(&json!({ "id": 1, "address": "x@example.com",
                                    "goto": "a@example.com,\u{202E}b@example.com" }))
        .unwrap();
        assert!(!a.goto_whole);
        let long = vec!["someone@example.com"; 600].join(",");
        let a = Alias::of(&json!({ "id": 2, "address": "y@example.com", "goto": long })).unwrap();
        assert!(a.goto_whole);
        assert_eq!(a.goto.len(), 600);
    }
}
