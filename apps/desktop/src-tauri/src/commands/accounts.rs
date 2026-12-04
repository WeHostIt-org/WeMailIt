//! The account commands: the Accounts screens and First Time Setup of the
//! desktop app (`design/mockups/desktop-accounts.html`), for the local owner
//! only.
//!
//! | Command | Does |
//! | --- | --- |
//! | `account_list` | The accounts with their servers, last sync and status. |
//! | `account_detect` | Runs the engine's Detect Settings for `mail.<domain>` (the Mailcow layout, the same detection as the web setup's), without signing in; `found` says whether IMAP answered on 993. |
//! | `account_lookup` | Looks up the settings the address's domain publishes (`autoconfig.<domain>`, then the domain's web site; the engine's `lookup_mail_settings`), without signing in: a suggestion with where it came from and, for each server, whether it is in the address's domain and whether its addresses are public. Stopped by `account_add_cancel`. |
//! | `account_add` | Signs in to the incoming server, then to the outgoing server (nothing is sent), then adds the account and saves its passwords. |
//! | `account_add_cancel` | Stops the check `account_add` is running, while it can still be stopped. |
//! | `account_change_password` | Signs in to both servers with the new password(s), then saves them (and the separate sending password, or removes it). |
//! | `account_remove` | Removes the account, its saved passwords and its downloaded mail from this computer. |
//! | `account_update_servers` | Server Settings: asks outside the window before a new host gets the saved passwords; signs in to the new servers with them, then saves them; a new IMAP host removes the downloaded mail. |
//! | `account_set_filter_server` | Server Settings → Filters (ManageSieve): the account's own filter host and port, or `null` for the default (the IMAP host on 4190). Asks outside the window before a new host gets the saved password; contacts nothing; keeps the downloaded mail. |
//!
//! The server has no routes for these (its mail accounts are added by Mailbox
//! Login), so these follow its rules where it has them: its `Endpoint` and
//! `MailAccountView` shapes, its host and email validation
//! (`crates/wemailit-server/src/settings.rs`, copied below because the desktop
//! cannot depend on the server crate), its error body and codes, its 15-second
//! password check (`MailOptions::verify_timeout`). The contract test checks the
//! shared shapes and every error against `api/openapi.json`.
//!
//! **Passwords** arrive only in the arguments of `account_add` and
//! `account_change_password`, as [`Password`] (`[redacted]` when printed, wiped
//! when dropped), and go to the engine, which keeps them in the secret store
//! (Windows Credential Manager in the app). Only that copy is wiped: the
//! webview's and Tauri's own copies of the IPC message are freed without
//! being wiped (Tauri lends the command its body and does not let it take it;
//! see `commands::arguments`). `account_update_servers` uses the saved ones and
//! never sees them. No result and no error contains one; errors are fixed
//! texts, never the mail server's words; the log gets the command name and the
//! error code only ([`dispatch`]).
//!
//! **A new server is confirmed outside the window.** Server Settings with an
//! IMAP or SMTP host that is not the saved one asks first, in a native dialog
//! shown from Rust ([`ServerConfirm`], [`HostChange`]), before the saved
//! passwords are offered to it; declining is `409 conflict` and changes
//! nothing. A new port or security on the same hosts asks nothing.
//!
//! **The sending check** signs in to the SMTP submission server and quits
//! (`Engine::verify_smtp_login_within`): nothing is sent. Only an SMTP `535` is
//! a refused sending password ("Sending Password" on the form); a server that
//! cannot check passwords now is "try later".
//!
//! **Connect policy.** The desktop engine runs with the permissive desktop
//! policy (it is the person's own computer): host names that resolve to private
//! networks are allowed, and so is any port. Cloud metadata addresses are still
//! refused, as by the server's validation.
//!
//! **Status.** "Connected", "Password Needed" and "Cannot Connect" come from the
//! last sync or check of the account ([`AccountStatus`]), which the engine keeps
//! in the mail database (`OwnerHandle::record_sync_outcome`), so they survive a
//! restart. A sync the mail server refuses (an IMAP `NO` without
//! `[UNAVAILABLE]` or a similar code), or that finds no saved password, records
//! "Password Needed". The saved IMAP password is removed
//! (`OwnerHandle::remove_password`) only when the server answered
//! `NO [AUTHENTICATIONFAILED]`; a bare `NO`, `NO [ALERT]`, a missing password,
//! a timeout, a network error or "try later" never removes it (see
//! `MailHost::after_sync`).

use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use wemailit_core::{
    Account, AccountConfig, AccountId, ConnectProblem, ErrorCode as MailCode, MailError,
    MailServer, Secret, ServerEndpoint, ServerUpdate, SyncOutcome, TransportSecurity,
    VerifyFailure, VerifyFailureKind,
};

use super::error::{mail_error, CommandError, ErrorCode, FieldError};
use super::mail::MailHost;
use super::wire::{AccountArgs, NoArgs};

/// The account command names, in [`dispatch`] order.
pub const ACCOUNT_COMMANDS: &[&str] = &[
    "account_list",
    "account_detect",
    "account_lookup",
    "account_add",
    "account_add_cancel",
    "account_change_password",
    "account_remove",
    "account_update_servers",
    "account_set_filter_server",
];

/// Longest name shown to recipients (the server's limit on sender names).
pub const MAX_NAME_CHARS: usize = 256;

/// Longest login name accepted (as a looked-up one).
pub const MAX_LOGIN_CHARS: usize = wemailit_core::autoconfig::MAX_LOGIN_CHARS;

/// Longest password accepted (the server's limit on stored secrets).
pub const MAX_PASSWORD_CHARS: usize = 1024;

/// Largest arguments of an account command, in bytes of JSON.
pub const MAX_ARGS_BYTES: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Wire
// ---------------------------------------------------------------------------

/// `TransportSecurity`: plain-text connections are not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    /// TLS from the start.
    Tls,
    /// STARTTLS on a plain connection.
    Starttls,
}

/// The server's `Endpoint`: a host, a port and its security.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Endpoint {
    /// Host name or IP address, without scheme or path.
    pub host: String,
    /// TCP port, 1–65535.
    pub port: u16,
    /// `tls` or `starttls`.
    pub security: Security,
}

impl From<&ServerEndpoint> for Endpoint {
    fn from(e: &ServerEndpoint) -> Self {
        Self {
            host: e.host.clone(),
            port: e.port,
            security: match e.security {
                TransportSecurity::Tls => Security::Tls,
                // The engine never stores an unencrypted transport.
                TransportSecurity::StartTls | TransportSecurity::None => Security::Starttls,
            },
        }
    }
}

impl Endpoint {
    fn to_core(&self) -> ServerEndpoint {
        ServerEndpoint::new(
            self.host.clone(),
            self.port,
            match self.security {
                Security::Tls => TransportSecurity::Tls,
                Security::Starttls => TransportSecurity::StartTls,
            },
        )
    }
}

/// What the last sync or check of an account found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    /// It worked.
    Connected,
    /// The mail server refused the saved password.
    PasswordNeeded,
    /// The mail server could not be reached or did not answer.
    CannotConnect,
}

impl AccountStatus {
    /// The status a failed sync leaves, if it says anything about the account.
    /// `PasswordNeeded` only for a clear refusal of the saved password (or none
    /// saved): the engine's `authentication_failed`. A timeout or network error
    /// is `CannotConnect`; "try later" (`server_rejected`) says nothing.
    pub fn after_failure(err: &MailError) -> Option<Self> {
        match err.code {
            MailCode::AuthenticationFailed => Some(Self::PasswordNeeded),
            MailCode::ConnectionFailed | MailCode::Timeout => Some(Self::CannotConnect),
            _ => None,
        }
    }

    /// The engine's stored form.
    pub fn to_core(self) -> SyncOutcome {
        match self {
            Self::Connected => SyncOutcome::Connected,
            Self::PasswordNeeded => SyncOutcome::PasswordNeeded,
            Self::CannotConnect => SyncOutcome::CannotConnect,
        }
    }

    /// From the engine's stored form.
    pub fn of(outcome: SyncOutcome) -> Self {
        match outcome {
            SyncOutcome::Connected => Self::Connected,
            SyncOutcome::PasswordNeeded => Self::PasswordNeeded,
            SyncOutcome::CannotConnect => Self::CannotConnect,
        }
    }
}

/// [`AccountStatus`] with when it was found.
#[derive(Debug, Clone, Serialize)]
pub struct AccountStateView {
    /// What was found.
    pub status: AccountStatus,
    /// When (Unix seconds).
    pub at: i64,
}

/// Which layout the account's servers follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    /// One host, IMAP 993 with TLS and SMTP 587 with STARTTLS.
    Mailcow,
    /// Anything else.
    Imap,
}

/// One account on the Accounts page: the server's `MailAccountView` fields plus
/// its servers, last sync and status. Never a password.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    /// Account id.
    pub id: String,
    /// Email address.
    pub email: String,
    /// Display name ("Sent As").
    pub display_name: String,
    /// Mailcow layout or not.
    pub kind: AccountKind,
    /// Incoming server.
    pub imap: Endpoint,
    /// Outgoing server.
    pub smtp: Endpoint,
    /// Latest successful sync of any of its folders (Unix seconds).
    pub last_synced_at: Option<i64>,
    /// What the last sync or check found (kept across restarts).
    pub state: Option<AccountStateView>,
    /// The account's own filter server (Server Settings → Filters
    /// (ManageSieve)); `null`: the IMAP host on port 4190.
    pub filter_server: Option<FilterServerView>,
}

/// A filter server (ManageSieve, always STARTTLS): a host and a port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterServerView {
    /// Host name or IP address, without scheme or path.
    pub host: String,
    /// TCP port, 1–65535.
    pub port: u16,
}

/// What `account_update_servers` saved.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdateView {
    /// The account with its new servers.
    pub account: AccountView,
    /// Whether the downloaded mail was removed (the IMAP host changed).
    pub mail_removed: bool,
}

/// The settings `account_detect` looked for.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectView {
    /// Whether an IMAP server answered at `imap`.
    pub found: bool,
    /// `mail.<domain>`, 993, TLS.
    pub imap: Endpoint,
    /// `mail.<domain>`, 587, STARTTLS (not contacted).
    pub smtp: Endpoint,
}

/// One server `account_lookup` suggests.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedView {
    /// Host name in ASCII (an international name in its `xn--` form).
    pub host: String,
    /// 993 or 143 (IMAP), 465 or 587 (SMTP).
    pub port: u16,
    /// Never unencrypted.
    pub security: Security,
    /// `in_domain` (the address's domain or a subdomain) or `elsewhere`.
    pub place: &'static str,
    /// `public`, `not_public` (any private, loopback, link-local or reserved
    /// address: the person must confirm it separately) or `not_found`.
    pub addresses: &'static str,
    /// A login name other than the email address, if the file names one.
    pub username: Option<String>,
}

/// Settings `account_lookup` found: a suggestion to show and confirm.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundView {
    /// `autoconfig_host` or `well_known`.
    pub source: &'static str,
    /// The address that answered, without its query.
    pub source_address: String,
    /// Incoming server.
    pub imap: SuggestedView,
    /// Outgoing server.
    pub smtp: SuggestedView,
    /// IMAP and SMTP entries of the file that were refused.
    pub refused: u32,
}

/// A source that gave nothing.
#[derive(Debug, Clone, Serialize)]
pub struct TriedView {
    /// `autoconfig_host` or `well_known`.
    pub source: &'static str,
    /// Why (`not_published`, `unreachable`, `timed_out`, `refused`,
    /// `too_large`, `not_settings`, `no_secure_settings`,
    /// `redirected_elsewhere`).
    pub problem: &'static str,
}

/// What `account_lookup` found.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupView {
    /// The domain asked, in ASCII.
    pub domain: String,
    /// The settings, if a source gave usable ones.
    pub found: Option<FoundView>,
    /// The sources that gave none, in order.
    pub tried: Vec<TriedView>,
}

fn suggested_view(
    endpoint: &ServerEndpoint,
    check: wemailit_core::HostCheck,
    username: Option<String>,
) -> SuggestedView {
    SuggestedView {
        host: endpoint.host.clone(),
        port: endpoint.port,
        security: Endpoint::from(endpoint).security,
        place: match check.place {
            wemailit_core::HostPlace::InDomain => "in_domain",
            wemailit_core::HostPlace::Elsewhere => "elsewhere",
        },
        addresses: match check.addresses {
            wemailit_core::HostAddresses::Public => "public",
            wemailit_core::HostAddresses::NotPublic => "not_public",
            wemailit_core::HostAddresses::NotFound => "not_found",
        },
        username,
    }
}

impl LookupView {
    fn of(domain: String, found: wemailit_core::MailSettingsLookup) -> Self {
        Self {
            domain,
            found: found.found.map(|f| FoundView {
                source: f.source.as_str(),
                source_address: f.source_address,
                imap: suggested_view(&f.imap, f.imap_host, f.imap_username),
                smtp: suggested_view(&f.smtp, f.smtp_host, f.smtp_username),
                refused: f.refused,
            }),
            tried: found
                .tried
                .iter()
                .map(|t| TriedView {
                    source: t.source.as_str(),
                    problem: t.problem.as_str(),
                })
                .collect(),
        }
    }
}

/// `account_lookup`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookupArgs {
    /// The email address whose domain's published settings are looked up.
    pub email: String,
}

/// A password argument: wiped when dropped, `[redacted]` when printed, never
/// serialised.
pub struct Password(Secret);

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| Self(Secret::new(s)))
    }
}

/// `account_detect`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetectArgs {
    /// The email address whose domain is looked at.
    pub email: String,
}

/// `account_add`. Without `imap` and `smtp` the Mailcow layout of the
/// address's domain is used; with them, both must be given.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddArgs {
    /// Name shown to recipients.
    pub display_name: String,
    /// Email address (also the login name).
    pub email: String,
    /// Mailbox password or app password.
    pub password: Password,
    /// A separate password for sending (the Outgoing Password field, shown after
    /// the outgoing server refused the mailbox password); absent or `null`: the
    /// mailbox password is used for sending too.
    #[serde(default)]
    pub smtp_password: Option<Password>,
    /// Incoming server.
    #[serde(default)]
    pub imap: Option<Endpoint>,
    /// Outgoing server.
    #[serde(default)]
    pub smtp: Option<Endpoint>,
    /// A login name other than the email address (Server Settings' Login
    /// Name, filled in from a looked-up suggestion); absent, `null` or
    /// empty: the email address. Used for both servers.
    #[serde(default)]
    pub username: Option<String>,
    /// The servers came from `account_lookup` (Use These Settings): the
    /// looked-up host names and whether the person ticked that a server is
    /// on a private network. Without that tick, an `imap` or `smtp` host
    /// named here must resolve to public addresses only when it is connected
    /// to, whatever it resolved to during the lookup.
    #[serde(default)]
    pub looked_up: Option<LookedUpArgs>,
}

/// [`AddArgs::looked_up`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookedUpArgs {
    /// The host names the lookup suggested (at most two).
    pub hosts: Vec<String>,
    /// The person ticked "Use A Server On A Private Network".
    #[serde(default)]
    pub private_network: bool,
}

/// `account_update_servers` (Server Settings): both servers, always.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateServersArgs {
    /// The account.
    pub account_id: i64,
    /// Incoming server.
    pub imap: Endpoint,
    /// Outgoing server.
    pub smtp: Endpoint,
}

/// `account_set_filter_server`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetFilterServerArgs {
    /// The account.
    pub account_id: i64,
    /// The filter server; `null`: the default (the IMAP host on 4190).
    pub server: Option<FilterServerView>,
}

/// `account_change_password`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangePasswordArgs {
    /// The account.
    pub account_id: i64,
    /// The new mailbox password.
    pub password: Password,
    /// A separate password for sending; absent or `null`: the mailbox password
    /// is used for sending too (a separate one saved before is removed).
    #[serde(default)]
    pub smtp_password: Option<Password>,
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Runs account command `name` with `args` (the JSON object `invoke` sent).
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not an account command.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    // A locked app answers nothing, before the arguments are read.
    let result = match host.check_unlocked() {
        Ok(()) => run(host, name, args).await,
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        // The command and the code only: never arguments or content.
        if err.status >= 500 && err.code != ErrorCode::MailServerUnavailable {
            tracing::warn!(command = name, code = err.code.as_str(), "command failed");
        } else {
            tracing::debug!(command = name, code = err.code.as_str(), "command refused");
        }
    }
    result
}

async fn run(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    // Measured without serialising: a serialised copy would hold the password
    // in one more buffer that is never wiped.
    if super::mail::json_size(&args, MAX_ARGS_BYTES) > MAX_ARGS_BYTES {
        return Err(CommandError::payload_too_large());
    }
    match name {
        "account_list" => to_json(list(host, parse(args)?).await),
        "account_detect" => to_json(detect(host, parse(args)?).await),
        "account_lookup" => to_json(lookup(host, parse(args)?).await),
        "account_add" => to_json(add(host, parse(args)?).await),
        "account_add_cancel" => {
            let NoArgs {} = parse(args)?;
            host.cancel_check();
            Ok(Value::Null)
        }
        "account_change_password" => to_json(change_password(host, parse(args)?).await),
        "account_remove" => to_json(remove(host, parse(args)?).await),
        "account_update_servers" => to_json(update_servers(host, parse(args)?).await),
        "account_set_filter_server" => to_json(set_filter_server(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, CommandError> {
    serde_json::from_value(args).map_err(|_| CommandError::invalid_body())
}

fn to_json<T: Serialize>(result: Result<T, CommandError>) -> Result<Value, CommandError> {
    serde_json::to_value(result?).map_err(|_| CommandError::internal())
}

fn id(value: i64) -> Result<AccountId, CommandError> {
    if value > 0 {
        Ok(AccountId(value))
    } else {
        Err(CommandError::not_found())
    }
}

// ---------------------------------------------------------------------------
// Validation (the server's rules, `crates/wemailit-server/src/settings.rs`)
// ---------------------------------------------------------------------------

/// The server's `parse_host`: a DNS name (lower case, no trailing dot) or an IP
/// address in its canonical form; names a resolver would read as a number are
/// refused.
fn parse_host(value: &str) -> Option<String> {
    let v = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = v.parse::<IpAddr>() {
        return Some(ip.to_canonical().to_string());
    }
    (is_dns_name(&v) && !looks_numeric(&v)).then_some(v)
}

fn looks_numeric(v: &str) -> bool {
    let number = |l: &str| match l.strip_prefix("0x") {
        Some(h) => h.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()),
    };
    let last = v.rsplit('.').next().unwrap_or("");
    last.bytes().all(|b| b.is_ascii_digit()) || v.split('.').all(number)
}

fn is_dns_name(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 253
        && v.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The server's `parse_domain`.
fn parse_domain(value: &str) -> Option<String> {
    let v = value
        .trim()
        .trim_start_matches('@')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let tld_ok = v
        .rsplit('.')
        .next()
        .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()));
    (v.contains('.') && is_dns_name(&v) && tld_ok).then_some(v)
}

/// The server's `normalize_email`.
fn normalize_email(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    if v.len() > 254 {
        return None;
    }
    let (local, domain) = v.rsplit_once('@')?;
    let local_ok = !local.is_empty()
        && local.chars().count() <= 64
        && !local.contains('@')
        && !local
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
        && local
            .chars()
            .all(|c| c.is_ascii() || c.to_lowercase().eq(std::iter::once(c)));
    let domain = parse_domain(domain)?;
    local_ok.then(|| format!("{local}@{domain}"))
}

/// Field problems, collected.
#[derive(Default)]
struct Problems(Vec<FieldError>);

impl Problems {
    fn add(&mut self, field: &str, code: &str, message: &str) {
        self.0.push(FieldError {
            field: field.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
        });
    }

    fn finish(self) -> Result<(), CommandError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(CommandError::validation(self.0))
        }
    }
}

const EMAIL_MESSAGE: &str = "Enter a full email address, such as name@example.com.";
const HOST_MESSAGE: &str =
    "Enter a host name such as mail.example.com, without https:// or a path.";

fn email(problems: &mut Problems, value: &str) -> String {
    normalize_email(value).unwrap_or_else(|| {
        problems.add("email", "invalid", EMAIL_MESSAGE);
        String::new()
    })
}

fn password(problems: &mut Problems, field: &str, value: &Password) {
    let text = value.0.expose();
    if text.is_empty() {
        problems.add(
            field,
            "required",
            "Enter your mailbox password or an app password.",
        );
    } else if text.chars().count() > MAX_PASSWORD_CHARS {
        problems.add(
            field,
            "too_long",
            &format!("Use at most {MAX_PASSWORD_CHARS} characters."),
        );
    }
}

/// The server's `endpoint` rule: a valid host (never a cloud metadata
/// address) and a port from 1.
fn endpoint(problems: &mut Problems, field: &str, e: &Endpoint) -> Endpoint {
    let host_field = format!("{field}.host");
    let host = if e.host.trim().is_empty() {
        problems.add(&host_field, "required", "Enter a host name.");
        String::new()
    } else if let Some(h) = parse_host(&e.host) {
        if h.parse::<IpAddr>()
            .is_ok_and(wemailit_core::is_cloud_metadata)
        {
            problems.add(
                &host_field,
                "metadata",
                "Cloud metadata addresses cannot be used as mail servers.",
            );
        }
        h
    } else {
        problems.add(&host_field, "invalid", HOST_MESSAGE);
        String::new()
    };
    if e.port == 0 {
        problems.add(
            &format!("{field}.port"),
            "invalid",
            "Enter a port from 1 to 65535.",
        );
    }
    Endpoint {
        host,
        port: e.port,
        security: e.security,
    }
}

/// The Mailcow layout for `email`'s domain: `mail.<domain>`.
fn mailcow(display_name: &str, email: &str) -> AccountConfig {
    let domain = email.rsplit_once('@').map_or("", |(_, d)| d);
    AccountConfig::mailcow(display_name, email, format!("mail.{domain}"))
}

/// The settings `account_add` was given, checked.
fn add_config(args: &AddArgs) -> Result<AccountConfig, CommandError> {
    let mut problems = Problems::default();
    let name = args.display_name.trim();
    if name.is_empty() {
        problems.add("displayName", "required", "Enter your name.");
    } else if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        problems.add(
            "displayName",
            "invalid",
            &format!("Use at most {MAX_NAME_CHARS} characters, on one line."),
        );
    }
    let email = email(&mut problems, &args.email);
    password(&mut problems, "password", &args.password);
    if let Some(smtp) = &args.smtp_password {
        password(&mut problems, "smtpPassword", smtp);
    }
    let servers = match (&args.imap, &args.smtp) {
        (Some(imap), Some(smtp)) => Some((
            endpoint(&mut problems, "imap", imap),
            endpoint(&mut problems, "smtp", smtp),
        )),
        (None, None) => None,
        (None, Some(_)) => {
            problems.add("imap", "required", "Enter the incoming server too.");
            None
        }
        (Some(_), None) => {
            problems.add("smtp", "required", "Enter the outgoing server too.");
            None
        }
    };
    let username = match args.username.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(login)
            if login.len() <= MAX_LOGIN_CHARS && login.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Some(login.to_owned())
        }
        Some(_) => {
            problems.add(
                "username",
                "invalid",
                &format!(
                    "Use at most {MAX_LOGIN_CHARS} letters, digits or symbols, without spaces."
                ),
            );
            None
        }
    };
    problems.finish()?;
    let mut config = mailcow(name, &email);
    config.username = username.filter(|u| !u.eq_ignore_ascii_case(&email));
    if let Some((imap, smtp)) = servers {
        // Servers typed in: not known to be a Mailcow server (Always Load
        // From This Sender relies on one).
        config.imap = imap.to_core();
        config.smtp = smtp.to_core();
        config.made_for_mailcow = false;
    }
    Ok(config)
}

/// The hosts of `config` that must resolve to public addresses only while
/// `account_add` connects ([`AddArgs::looked_up`] without the private-network
/// tick): the looked-up names that are still the IMAP or SMTP host.
fn public_only_hosts(
    looked_up: Option<&LookedUpArgs>,
    config: &AccountConfig,
) -> Result<Vec<String>, CommandError> {
    let Some(looked_up) = looked_up else {
        return Ok(Vec::new());
    };
    if looked_up.hosts.len() > 2 {
        return Err(CommandError::invalid_body());
    }
    let mut hosts = Vec::new();
    for host in &looked_up.hosts {
        let host = parse_host(host).ok_or_else(CommandError::invalid_body)?;
        if !looked_up.private_network
            && [&config.imap.host, &config.smtp.host]
                .iter()
                .any(|h| h.eq_ignore_ascii_case(&host))
            && !hosts.contains(&host)
        {
            hosts.push(host);
        }
    }
    Ok(hosts)
}

/// A looked-up server refused because its name now points to a private
/// network or this computer: said plainly on its host field.
fn not_public_now(err: CommandError) -> CommandError {
    let Some(field) = err
        .fields
        .as_ref()
        .and_then(|f| f.first())
        .filter(|f| f.code == ConnectProblem::NotAllowed.as_str())
        .map(|f| f.field.clone())
    else {
        return err;
    };
    let message = "WeMailIt did not connect: this server's name now points to a private network \
                   or to this computer, and the settings found did not say so. Press Detect \
                   Settings again, or enter the settings yourself.";
    with_field(
        CommandError::new(502, ErrorCode::MailServerUnavailable, message),
        &field,
        ConnectProblem::NotAllowed.as_str(),
        message,
    )
}

/// Requires hosts to resolve to public addresses only, in the engine's
/// connect policy, while held; taken back when dropped.
struct PublicOnly {
    engine: wemailit_core::Engine,
    hosts: Vec<String>,
}

impl PublicOnly {
    fn require(engine: &wemailit_core::Engine, hosts: Vec<String>) -> Self {
        if !hosts.is_empty() {
            let policy = hosts
                .iter()
                .fold((*engine.policy()).clone(), |p, h| p.require_public(h));
            // The desktop policy stays the desktop policy: this cannot fail.
            let _ = engine.set_policy(policy);
        }
        Self {
            engine: engine.clone(),
            hosts,
        }
    }
}

impl Drop for PublicOnly {
    fn drop(&mut self) {
        if self.hosts.is_empty() {
            return;
        }
        let policy = self
            .hosts
            .iter()
            .fold((*self.engine.policy()).clone(), |p, h| {
                p.without_required_public(h)
            });
        let _ = self.engine.set_policy(policy);
    }
}

// ---------------------------------------------------------------------------
// Errors of a check
// ---------------------------------------------------------------------------

/// What a check was for: the texts differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Add,
    ChangePassword,
}

/// Which server a connection problem belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    Imap,
    Smtp,
}

/// `409 conflict`: the check was stopped (`account_add_cancel`).
pub fn check_stopped() -> CommandError {
    CommandError::new(
        409,
        ErrorCode::Conflict,
        "The check was stopped. Nothing was saved.",
    )
}

/// `500 internal`: the sending password could not be saved after the account
/// was added, and removing the account again failed too.
pub fn half_added() -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        "The sending password could not be saved, and the account may still be listed. Remove \
         it in Settings, then add it again.",
    )
}

fn with_field(err: CommandError, field: &str, code: &str, message: &str) -> CommandError {
    CommandError {
        fields: Some(vec![FieldError {
            field: field.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
        }]),
        ..err
    }
}

/// The mail server refused the password.
fn rejected(purpose: Purpose) -> CommandError {
    let (message, field) = match purpose {
        Purpose::Add => (
            "The mail server did not accept this email address and password. Check both, or \
             use an app password if your mail provider gives you one.",
            "password",
        ),
        Purpose::ChangePassword => (
            "The mail server did not accept this password. Check it and try again.",
            "password",
        ),
    };
    with_field(
        CommandError::new(422, ErrorCode::MailAuthenticationFailed, message),
        field,
        "rejected",
        message,
    )
}

/// The outgoing server refused the sending password. `separate`: it was the
/// Outgoing Password (else the mailbox password, used for sending too).
fn smtp_rejected(purpose: Purpose, separate: bool) -> CommandError {
    let message = match (purpose, separate) {
        (_, true) => "The outgoing server (SMTP) did not accept this password.",
        (Purpose::Add, false) => {
            "Reading mail works with your password, but the outgoing server (SMTP) did not \
             accept it. If your mail server uses a separate password for sending, enter it here."
        }
        (Purpose::ChangePassword, false) => {
            "Reading mail works with the new password, but the outgoing server (SMTP) did not \
             accept it. Enter the password for sending below."
        }
    };
    with_field(
        CommandError::new(422, ErrorCode::MailAuthenticationFailed, message),
        "smtpPassword",
        "rejected",
        message,
    )
}

/// Server Settings: the new server refused the saved password (or none is
/// saved). Nothing was changed, and the saved password is kept: a new server
/// refusing it says nothing about the one in use.
fn saved_rejected(server: MailServer) -> CommandError {
    let (message, field) = match server {
        MailServer::Imap => (
            "The mail server no longer accepts the saved password.",
            "password",
        ),
        MailServer::Smtp => (
            "The outgoing server (SMTP) did not accept the saved password for sending.",
            "smtpPassword",
        ),
    };
    with_field(
        CommandError::new(422, ErrorCode::MailAuthenticationFailed, message),
        field,
        "saved_rejected",
        message,
    )
}

/// The mail server asked to wait, or cannot check passwords now.
fn try_later() -> CommandError {
    let message = "The mail server cannot check the password right now. Wait a few minutes, then \
                   try again.";
    with_field(
        CommandError::new(502, ErrorCode::MailServerUnavailable, message),
        "form",
        "try_later",
        message,
    )
}

/// A connection problem, on the field of `server`'s host. The code is the
/// [`ConnectProblem`] name (`unreachable` when the engine does not say).
fn unreachable(err: &MailError, server: Server) -> CommandError {
    let field = match server {
        Server::Imap => "imap.host",
        Server::Smtp => "smtp.host",
    };
    if err.code == MailCode::Timeout {
        let message = "The mail server did not answer in time.";
        return with_field(
            CommandError::new(504, ErrorCode::MailServerTimeout, message),
            field,
            ConnectProblem::NoAnswer.as_str(),
            message,
        );
    }
    let problem = err.connect_problem();
    let message = match problem {
        Some(ConnectProblem::NameNotFound) => "No server with this name was found.",
        Some(ConnectProblem::Certificate) => {
            "The server's certificate could not be verified. There is no way to skip this check."
        }
        Some(ConnectProblem::NotEncrypted) => "The server offers no encrypted connection.",
        Some(ConnectProblem::NoAnswer) => "The mail server did not answer in time.",
        Some(ConnectProblem::NotMailServer) => "The server did not answer like a mail server.",
        Some(ConnectProblem::NotAllowed) => {
            "WeMailIt does not connect to the address this server's name points to."
        }
        _ => "The mail server could not be reached.",
    };
    with_field(
        CommandError::new(502, ErrorCode::MailServerUnavailable, message),
        field,
        problem.map_or("unreachable", ConnectProblem::as_str),
        message,
    )
}

/// Maps a failed check of `server` with the password `refused` stands for:
/// everything but the refusal itself is the same for every check.
fn check_error(
    failure: &VerifyFailure,
    server: Server,
    refused: impl FnOnce() -> CommandError,
) -> CommandError {
    let err = &failure.error;
    match (failure.kind, err.code) {
        (VerifyFailureKind::Rejected, _) | (_, MailCode::AuthenticationFailed) => refused(),
        (VerifyFailureKind::Unavailable, _) => try_later(),
        (_, MailCode::ConnectionFailed | MailCode::Timeout) => unreachable(err, server),
        (_, MailCode::ServerRejected) => {
            let message = "The server did not answer like a mail server.";
            with_field(
                CommandError::new(502, ErrorCode::MailServerUnavailable, message),
                match server {
                    Server::Imap => "imap.host",
                    Server::Smtp => "smtp.host",
                },
                ConnectProblem::NotMailServer.as_str(),
                message,
            )
        }
        _ => field_or_mail_error(err),
    }
}

/// Maps a failed password check against the incoming server.
fn verify_error(failure: &VerifyFailure, purpose: Purpose) -> CommandError {
    check_error(failure, Server::Imap, || rejected(purpose))
}

/// Maps a failed sending check. `separate`: the Outgoing Password was checked.
fn smtp_verify_error(failure: &VerifyFailure, purpose: Purpose, separate: bool) -> CommandError {
    check_error(failure, Server::Smtp, || smtp_rejected(purpose, separate))
}

/// Maps a failed check of Server Settings (with the saved passwords).
fn server_check_error(server: MailServer, failure: &VerifyFailure) -> CommandError {
    let which = match server {
        MailServer::Imap => Server::Imap,
        MailServer::Smtp => Server::Smtp,
    };
    check_error(failure, which, || saved_rejected(server))
}

/// Maps a failed save (`add_account`): it checks the outgoing server's name
/// and signs in once more, seconds after the check worked, so a connection
/// problem now is the outgoing server's.
fn save_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::AuthenticationFailed => rejected(Purpose::Add),
        MailCode::ConnectionFailed | MailCode::Timeout => unreachable(err, Server::Smtp),
        MailCode::ServerRejected => try_later(),
        _ => field_or_mail_error(err),
    }
}

/// An invalid setting the engine named, on its field; else the usual mapping.
fn field_or_mail_error(err: &MailError) -> CommandError {
    match (err.code, err.field) {
        (MailCode::InvalidInput, Some(field @ ("imap.host" | "smtp.host"))) => {
            CommandError::problem(field, "invalid", HOST_MESSAGE)
        }
        (MailCode::InvalidInput, Some("email")) => {
            CommandError::problem("email", "invalid", EMAIL_MESSAGE)
        }
        _ => mail_error(err),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn kind_of(config: &AccountConfig) -> AccountKind {
    let layout = AccountConfig::mailcow("", "", config.imap.host.clone());
    if config.imap == layout.imap && config.smtp == layout.smtp {
        AccountKind::Mailcow
    } else {
        AccountKind::Imap
    }
}

async fn view_of(host: &MailHost, account: Account) -> Result<AccountView, CommandError> {
    let mail = host.mail()?;
    let folders = mail
        .list_folders(account.id)
        .await
        .map_err(|e| mail_error(&e))?;
    let state = mail
        .sync_outcome(account.id)
        .await
        .map_err(|e| mail_error(&e))?
        .map(|recorded| AccountStateView {
            status: AccountStatus::of(recorded.outcome),
            at: recorded.at,
        });
    Ok(AccountView {
        id: account.id.0.to_string(),
        kind: kind_of(&account.config),
        imap: Endpoint::from(&account.config.imap),
        smtp: Endpoint::from(&account.config.smtp),
        last_synced_at: folders.iter().filter_map(|f| f.last_synced_at).max(),
        state,
        filter_server: account
            .config
            .filters
            .as_ref()
            .filter(|f| !f.is_default_for(&account.config.imap.host))
            .map(|f| FilterServerView {
                host: f.host.clone(),
                port: f.port,
            }),
        email: account.config.email,
        display_name: account.config.display_name,
    })
}

async fn list(host: &MailHost, _: NoArgs) -> Result<Vec<AccountView>, CommandError> {
    let accounts = host.mail()?.accounts().await.map_err(|e| mail_error(&e))?;
    let mut views = Vec::with_capacity(accounts.len());
    for account in accounts {
        match view_of(host, account).await {
            Ok(view) => views.push(view),
            // Removed meanwhile.
            Err(e) if e == CommandError::not_found() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(views)
}

async fn own_account(host: &MailHost, account: AccountId) -> Result<Account, CommandError> {
    host.mail()?
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account)
        .ok_or_else(CommandError::not_found)
}

async fn detect(host: &MailHost, args: DetectArgs) -> Result<DetectView, CommandError> {
    host.hit_check()?;
    let email = normalize_email(&args.email)
        .ok_or_else(|| CommandError::problem("email", "invalid", EMAIL_MESSAGE))?;
    let config = mailcow("-", &email);
    let engine = host.engine()?.clone();
    let (slot, cancel) = host.check_slot()?;
    // The engine's one Detect Settings (as the server's setup): one lookup,
    // every address vetted, the connections pinned to them, no credentials.
    // On this computer a private address is the person's own network, so
    // private addresses are allowed; loopback, link-local, cloud metadata
    // and reserved ones never are. The view shows whether IMAP answered.
    // Stop (`account_add_cancel`) ends it at once, as a lookup.
    let detection = tokio::select! {
        Ok(()) = cancel => return Err(lookup_stopped()),
        d = tokio::time::timeout(
            host.policy().check_timeout,
            engine.detect_mailcow(&config.imap.host, true),
        ) => d,
    };
    host.keep_check(&slot);
    drop(slot);
    let found = match detection {
        Ok(Ok(detection)) => detection.services().imap == wemailit_core::Finding::Found,
        // Out of time, or a domain that is no host name WeMailIt connects to.
        Err(_) => false,
        Ok(Err(e)) if matches!(e.code, MailCode::InvalidInput) => false,
        Ok(Err(e)) => return Err(mail_error(&e)),
    };
    Ok(DetectView {
        found,
        imap: Endpoint::from(&config.imap),
        smtp: Endpoint::from(&config.smtp),
    })
}

/// `409 conflict`: the lookup was stopped (`account_add_cancel`).
fn lookup_stopped() -> CommandError {
    CommandError::new(
        409,
        ErrorCode::Conflict,
        "The lookup was stopped. Nothing was filled in.",
    )
}

/// Looks up the settings the address's domain publishes (the engine's
/// `lookup_mail_settings`: its rules and limits, nothing signed in to). On
/// this computer a suggested server on a private address is kept and marked
/// `not_public`, for the form to confirm separately; it is never fetched
/// from. Stopped by `account_add_cancel` (Stop).
async fn lookup(host: &MailHost, args: LookupArgs) -> Result<LookupView, CommandError> {
    let email = args.email.trim().to_owned();
    let domain = wemailit_core::lookup_domain(&email)
        .ok_or_else(|| CommandError::problem("email", "invalid", EMAIL_MESSAGE))?;
    let mail = host.mail()?;
    let (slot, cancel) = host.check_slot()?;
    let found = tokio::select! {
        Ok(()) = cancel => return Err(lookup_stopped()),
        found = mail.lookup_mail_settings(email) => found,
    };
    host.keep_check(&slot);
    drop(slot);
    let found = found.map_err(|e| lookup_error(&e))?;
    Ok(LookupView::of(domain, found))
}

/// A lookup the engine refused: its own limit (minutes), or one running or
/// every place taken (a moment), each said as it is.
fn lookup_error(err: &MailError) -> CommandError {
    if wemailit_core::is_lookup_limit(err) {
        return CommandError {
            retry_after_seconds: Some(
                i64::try_from(wemailit_core::PERSON_LOOKUP_WINDOW.as_secs()).unwrap_or(600),
            ),
            ..CommandError::new(
                429,
                ErrorCode::RateLimited,
                "Too many lookups in a short time. Try again in a few minutes, or enter the \
                 settings yourself.",
            )
        };
    }
    if err.code == MailCode::Busy {
        return CommandError::mail_busy(
            "WeMailIt is busy looking up mail settings. Try again in a moment.",
        );
    }
    field_or_mail_error(err)
}

/// Checks the password with the incoming server, then the sending password with
/// the outgoing server (both stoppable with `account_add_cancel`), then adds
/// the account in a task of its own that neither a closed window nor app exit
/// cuts off. A separate sending password is saved right after the account; if
/// it cannot be, the account is removed again: nothing is left half added.
async fn add(host: &MailHost, args: AddArgs) -> Result<AccountView, CommandError> {
    host.hit_check()?;
    let config = add_config(&args)?;
    let public_only = public_only_hosts(args.looked_up.as_ref(), &config)?;
    let Password(password) = args.password;
    let smtp_password = args.smtp_password.map(|Password(p)| p);
    let mail = host.mail()?;
    let existing = mail.accounts().await.map_err(|e| mail_error(&e))?;
    if existing
        .iter()
        .any(|a| a.config.email.eq_ignore_ascii_case(&config.email))
    {
        return Err(CommandError::problem(
            "email",
            "duplicate",
            "This account is already on this computer.",
        ));
    }
    let engine = host.engine()?.clone();
    let (slot, cancel) = host.check_slot()?;
    let limit = host.policy().check_timeout;
    // Looked-up servers without the private-network tick: every connection
    // of this add (both checks and the save) resolves the name once, checks
    // every address is public and connects only to a checked one.
    let refused_private = !public_only.is_empty();
    let public_only = PublicOnly::require(&engine, public_only);
    let checks = async {
        engine
            .verify_login_within(&config.imap, config.login_name(), &password, Some(limit))
            .await
            .map_err(|f| verify_error(&f, Purpose::Add))?;
        let sending = smtp_password.as_ref().unwrap_or(&password);
        engine
            .verify_smtp_login_within(&config.smtp, config.login_name(), sending, Some(limit))
            .await
            .map_err(|f| smtp_verify_error(&f, Purpose::Add, smtp_password.is_some()))
    };
    let not_public = move |e: CommandError| {
        if refused_private {
            not_public_now(e)
        } else {
            e
        }
    };
    tokio::select! {
        Ok(()) = cancel => return Err(check_stopped()),
        checked = checks => checked.map_err(not_public)?,
    }
    host.keep_check(&slot);
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _held = (slot, guard, public_only);
        let account = mail
            .add_account(config, password)
            .await
            .map_err(|e| not_public(save_error(&e)))?;
        if let Some(sending) = smtp_password {
            if let Err(e) = mail.set_smtp_password(account.id, Some(sending)).await {
                // Do not leave an account without its sending password behind.
                if let Err(undo) = mail.remove_account(account.id).await {
                    tracing::warn!(
                        command = "account_add",
                        code = undo.code.as_str(),
                        "removing a half-added account failed"
                    );
                    return Err(half_added());
                }
                return Err(mail_error(&e));
            }
        }
        Ok(account)
    });
    let account = match task.await {
        Ok(result) => result?,
        Err(_) => return Err(CommandError::internal()),
    };
    host.record_status(account.id, AccountStatus::Connected)
        .await;
    view_of(host, account).await
}

/// Signs in to the incoming server with the new password and to the outgoing
/// server with the sending password (the separate one, or the new one); only
/// then saves them (or removes a separate one). Saved under the password lock,
/// so a sync that started with the old password cannot remove the new one
/// ([`MailHost::lock_passwords`]).
async fn change_password(
    host: &MailHost,
    args: ChangePasswordArgs,
) -> Result<AccountView, CommandError> {
    host.hit_check()?;
    let account_id = id(args.account_id)?;
    let mut problems = Problems::default();
    password(&mut problems, "password", &args.password);
    if let Some(smtp) = &args.smtp_password {
        password(&mut problems, "smtpPassword", smtp);
    }
    problems.finish()?;
    let account = own_account(host, account_id).await?;
    let Password(new_password) = args.password;
    let smtp_password = args.smtp_password.map(|Password(p)| p);
    let engine = host.engine()?.clone();
    let mail = host.mail()?;
    let (slot, _cancel) = host.check_slot()?;
    let limit = host.policy().check_timeout;
    let login = account.config.login_name();
    engine
        .verify_login_within(&account.config.imap, login, &new_password, Some(limit))
        .await
        .map_err(|f| verify_error(&f, Purpose::ChangePassword))?;
    let sending = smtp_password.as_ref().unwrap_or(&new_password);
    engine
        .verify_smtp_login_within(&account.config.smtp, login, sending, Some(limit))
        .await
        .map_err(|f| smtp_verify_error(&f, Purpose::ChangePassword, smtp_password.is_some()))?;
    host.keep_check(&slot);
    let guard = host.in_flight().start();
    let task_host = host.clone();
    let task = tokio::spawn(async move {
        let _held = (slot, guard);
        let _passwords = task_host.lock_passwords().await;
        // From here a sync that started earlier no longer counts.
        task_host.bump_password_epoch(account_id);
        mail.set_password(account_id, new_password).await?;
        mail.set_smtp_password(account_id, smtp_password).await?;
        // And again now that the last password is saved, still under the
        // lock: no sync whose epoch was read while the passwords were being
        // written counts either.
        task_host.bump_password_epoch(account_id);
        task_host
            .record_status(account_id, AccountStatus::Connected)
            .await;
        Ok::<(), MailError>(())
    });
    match task.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(mail_error(&e)),
        Err(_) => return Err(CommandError::internal()),
    }
    view_of(host, account).await
}

/// What Server Settings asks before the saved passwords go to a host they
/// were not saved for ([`ServerConfirm`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChange {
    /// The account's email address.
    pub email: String,
    /// The incoming host, if the new one is not the saved one.
    pub imap: Option<HostMove>,
    /// The outgoing host, if the new one is not the saved one.
    pub smtp: Option<HostMove>,
    /// The filter server's host (ManageSieve), if the new one is not the
    /// one in use ([`HostChange::filter_server`]).
    pub filters: Option<HostMove>,
}

/// One server's host in a [`HostChange`]: the saved one and the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMove {
    /// The saved host.
    pub from: String,
    /// The new host.
    pub to: String,
}

/// The longest new host Server Settings asks about, in characters. A longer
/// one is refused as a field problem before any dialog, so the dialog never
/// has to show a host it cannot show whole.
pub const MAX_CONFIRMED_HOST_CHARS: usize = 100;

impl HostChange {
    /// The change from `saved` to the new `imap` and `smtp` endpoints, when a
    /// host differs (compared as the engine's [`wemailit_core::same_host`]:
    /// without case or a trailing dot); `None` for a change of only ports or
    /// security.
    ///
    /// A new IMAP host also resets the account's own filter server to the
    /// default (the new IMAP host on 4190; the engine's `update_servers`):
    /// when one is set, the dialog shows that move as well.
    pub fn between(saved: &AccountConfig, imap: &Endpoint, smtp: &Endpoint) -> Option<Self> {
        let changed = |old: &str, new: &str| {
            (!wemailit_core::same_host(old, new)).then(|| HostMove {
                from: old.to_owned(),
                to: new.to_owned(),
            })
        };
        let imap_move = changed(&saved.imap.host, &imap.host);
        let filters = match (&imap_move, saved.filter_server()) {
            (Some(_), (current, true)) => changed(&current.host, &imap.host),
            _ => None,
        };
        let change = Self {
            email: saved.email.clone(),
            imap: imap_move,
            smtp: changed(&saved.smtp.host, &smtp.host),
            filters,
        };
        (change.imap.is_some() || change.smtp.is_some()).then_some(change)
    }

    /// The change of the filter server's host from the one `saved` uses now
    /// (its setting, else its IMAP host) to `new_host`; `None` for the same
    /// host (a new port asks nothing, as for IMAP and SMTP).
    pub fn filter_server(saved: &AccountConfig, new_host: &str) -> Option<Self> {
        let (current, _) = saved.filter_server();
        (!wemailit_core::same_host(&current.host, new_host)).then(|| Self {
            email: saved.email.clone(),
            imap: None,
            smtp: None,
            filters: Some(HostMove {
                from: current.host,
                to: new_host.to_owned(),
            }),
        })
    }

    /// `422` with a field problem for each new host longer than
    /// [`MAX_CONFIRMED_HOST_CHARS`] (`imap.host`, `smtp.host`), before any
    /// dialog is shown.
    ///
    /// # Errors
    ///
    /// The validation error, when a new host is too long.
    pub fn check_lengths(&self) -> Result<(), CommandError> {
        let mut problems = Problems::default();
        for (field, change) in [
            ("imap.host", &self.imap),
            ("smtp.host", &self.smtp),
            ("server.host", &self.filters),
        ] {
            if change
                .as_ref()
                .is_some_and(|c| c.to.chars().count() > MAX_CONFIRMED_HOST_CHARS)
            {
                problems.add(
                    field,
                    "too_long",
                    &format!("Use a host name of at most {MAX_CONFIRMED_HOST_CHARS} characters."),
                );
            }
        }
        problems.finish()
    }

    /// The dialog's title.
    pub fn title(&self) -> &'static str {
        "Sign In To A New Mail Server?"
    }

    /// The dialog's text: the address, then for each server that changes the
    /// saved host and the new host, each on a line of its own, and that the
    /// saved password goes there.
    pub fn text(&self) -> String {
        let mut text = format!(
            "The Server Settings for {} name a new mail server. WeMailIt will sign in there \
             with the password saved for this account.",
            self.email
        );
        for (server, change) in [
            ("Incoming", &self.imap),
            ("Outgoing", &self.smtp),
            ("Filter", &self.filters),
        ] {
            if let Some(change) = change {
                for line in [
                    "\n\n",
                    server,
                    " server, saved:\n",
                    &change.from,
                    "\n",
                    server,
                    " server, new:\n",
                    &change.to,
                ] {
                    text.push_str(line);
                }
            }
        }
        text.push_str("\n\nGo on only if you made this change yourself and trust this server.");
        text
    }
}

/// Asks the person, outside the app window, whether the saved passwords may be
/// offered to a new host ([`HostChange`]). The native dialog in the app; tests
/// supply the answer.
pub trait ServerConfirm: Send + Sync + fmt::Debug {
    /// Shows the question and waits for the answer: `true` only when the
    /// person chose to sign in to the new server. Blocks; called on a blocking
    /// thread.
    fn confirm(&self, change: &HostChange) -> bool;
}

/// The label of the button that goes on in [`NativeServerConfirm`].
pub const SIGN_IN_BUTTON: &str = "Sign In";

/// The label of the button that does not.
pub const CANCEL_BUTTON: &str = "Cancel";

/// The native confirmation (`rfd`), over the app's main window, as a warning
/// with the buttons Cancel and Sign In. Cancel is the default button (Enter),
/// and Escape or closing the dialog also answer no.
///
/// `rfd` offers no choice of default button: the first one is the default. So
/// Cancel is passed as `rfd`'s first ("ok") button and Sign In as its second,
/// and only the answer "Sign In" counts as yes. On Windows this is a Task
/// Dialog (`rfd`'s `common-controls-v6`; the app's manifest asks for Common
/// Controls 6), which shows the two labels.
pub struct NativeServerConfirm<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> NativeServerConfirm<R> {
    /// The dialog for `app`'s main window.
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> fmt::Debug for NativeServerConfirm<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeServerConfirm")
    }
}

impl<R: tauri::Runtime> ServerConfirm for NativeServerConfirm<R> {
    fn confirm(&self, change: &HostChange) -> bool {
        use tauri::Manager as _;
        let mut dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(change.title())
            .set_description(change.text())
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                CANCEL_BUTTON.to_owned(),
                SIGN_IN_BUTTON.to_owned(),
            ));
        if let Some(window) = self.app.get_webview_window(crate::MAIN_WINDOW) {
            dialog = dialog.set_parent(&window);
        }
        is_sign_in(&dialog.show())
    }
}

/// Whether the native dialog's answer is the Sign In button (and nothing else:
/// Cancel, Escape, closing it, or a failure to show it are all no).
pub fn is_sign_in(answer: &rfd::MessageDialogResult) -> bool {
    matches!(answer, rfd::MessageDialogResult::Custom(label) if label == SIGN_IN_BUTTON)
}

/// `409 conflict`: the person did not agree to sign in to the new server.
/// Nothing was contacted or changed.
pub fn server_change_declined() -> CommandError {
    CommandError::new(
        409,
        ErrorCode::Conflict,
        "WeMailIt did not sign in to the new server. Nothing was changed.",
    )
}

/// Server Settings: checks the new servers with the saved passwords (the
/// engine's `update_servers`: IMAP sign-in and folder list, then SMTP sign-in,
/// nothing sent), then saves them; a new IMAP host name removes the downloaded
/// mail and resets the account's own filter server to the default (the new
/// IMAP host on 4190), so the saved password no longer goes to a filter host
/// chosen for the old server. In a task of its own that neither a closed window nor app exit cuts
/// off. A refused saved password is reported and kept (see [`saved_rejected`]).
///
/// When the IMAP or the SMTP host is not the saved one, the person is asked
/// first, outside the window ([`ServerConfirm`], from Rust), before any
/// connection is made: a hostile page in the window cannot send the saved
/// passwords to a server of its choosing. Declining is `409 conflict`
/// ([`server_change_declined`]) and changes nothing.
///
/// The password lock is held for the whole task: a sync that starts meanwhile
/// waits for it and then reads the new epoch, and one that ends meanwhile finds
/// the epoch changed. No deadlock: the engine's `update_servers` waits for a
/// running sync's engine work (its sync lock), but a sync takes the password
/// lock only before that work starts (to read the epoch) and after it has
/// ended and released the engine's lock (`MailHost::after_sync`), never while
/// holding it; and nothing the engine does here waits for the desktop's locks.
/// The lock is global (every account's password commands wait for it), so the
/// engine waits for a running sync of this account at most the check time
/// limit (`check_timeout`, as each check), not the sync timeout, and then fails
/// as busy ("try again in a moment") without changing anything.
async fn update_servers(
    host: &MailHost,
    args: UpdateServersArgs,
) -> Result<ServerUpdateView, CommandError> {
    host.hit_check()?;
    let account_id = id(args.account_id)?;
    let mut problems = Problems::default();
    let imap = endpoint(&mut problems, "imap", &args.imap);
    let smtp = endpoint(&mut problems, "smtp", &args.smtp);
    problems.finish()?;
    let account = own_account(host, account_id).await?;
    let mail = host.mail()?;
    let (slot, _cancel) = host.check_slot()?;
    // Not stoppable: the dialog's Cancel is off while it checks.
    host.keep_check(&slot);
    if let Some(change) = HostChange::between(&account.config, &imap, &smtp) {
        change.check_lengths()?;
        let confirm = host.server_confirm()?;
        let agreed = tokio::task::spawn_blocking(move || confirm.confirm(&change))
            .await
            .map_err(|_| CommandError::internal())?;
        if !agreed {
            return Err(server_change_declined());
        }
    }
    let limit = host.policy().check_timeout;
    let guard = host.in_flight().start();
    let task_host = host.clone();
    let task = tokio::spawn(async move {
        let _held = (slot, guard);
        let _passwords = task_host.lock_passwords().await;
        // A sync of the old servers that ends meanwhile no longer counts.
        task_host.bump_password_epoch(account_id);
        let result = mail
            .update_servers(account_id, imap.to_core(), smtp.to_core(), limit)
            .await;
        if let Ok(ServerUpdate::Saved { .. }) = &result {
            task_host.bump_password_epoch(account_id);
            task_host
                .record_status(account_id, AccountStatus::Connected)
                .await;
        }
        result
    });
    match task.await {
        Ok(Ok(ServerUpdate::Saved {
            account,
            mail_removed,
        })) => Ok(ServerUpdateView {
            account: view_of(host, account).await?,
            mail_removed,
        }),
        Ok(Ok(ServerUpdate::CheckFailed(f))) => Err(server_check_error(f.server, &f.failure)),
        Ok(Err(e)) => Err(field_or_mail_error(&e)),
        Err(_) => Err(CommandError::internal()),
    }
}

/// Server Settings → Filters (ManageSieve): stores the account's own filter
/// server, or `null` for the default (the IMAP host on 4190; the IMAP host on
/// 4190 given here is stored as the default too). Contacts nothing: the
/// Filters page connects there when it is opened, always with STARTTLS and
/// certificate checks, and signs in with the account's saved password.
///
/// The host is validated as a mail server host (`server.host`, `server.port`;
/// cloud metadata addresses refused), then checked by the engine's connect
/// policy as a mail server endpoint the person entered. A host other than the
/// one in use is confirmed first, outside the window ([`ServerConfirm`],
/// [`HostChange::filter_server`]), because the saved password will be sent
/// there; declining is `409 conflict` and changes nothing. As with a new IMAP
/// or SMTP host, the saved password is kept (the desktop's Server Settings
/// never drop it); the downloaded mail is kept too.
///
/// Counted like the other account commands ([`MailHost::hit_check`]), and
/// holds the one check slot ([`MailHost::check_slot`]) from before the
/// confirmation to the end, so only one native confirmation is open at a
/// time (another check or filter server change meanwhile is `429
/// mail_busy`).
async fn set_filter_server(
    host: &MailHost,
    args: SetFilterServerArgs,
) -> Result<AccountView, CommandError> {
    host.hit_check()?;
    let account_id = id(args.account_id)?;
    let server = match &args.server {
        None => None,
        Some(server) => {
            let mut problems = Problems::default();
            let checked = endpoint(
                &mut problems,
                "server",
                &Endpoint {
                    host: server.host.clone(),
                    port: server.port,
                    security: Security::Starttls,
                },
            );
            problems.finish()?;
            Some(wemailit_core::FilterServer::new(checked.host, checked.port))
        }
    };
    let account = own_account(host, account_id).await?;
    // One check or confirmation at a time, as in `update_servers`: no second
    // native dialog over a first one.
    let (slot, _cancel) = host.check_slot()?;
    host.keep_check(&slot);
    let new_host = server
        .as_ref()
        .map_or_else(|| account.config.imap.host.clone(), |s| s.host.clone());
    if let Some(change) = HostChange::filter_server(&account.config, &new_host) {
        change.check_lengths()?;
        let confirm = host.server_confirm()?;
        let agreed = tokio::task::spawn_blocking(move || confirm.confirm(&change))
            .await
            .map_err(|_| CommandError::internal())?;
        if !agreed {
            return Err(server_change_declined());
        }
    }
    let saved = host
        .mail()?
        .set_filter_server(account_id, server)
        .await
        .map_err(|e| match (e.code, e.field) {
            (MailCode::InvalidInput, Some(field @ ("filters.host" | "filters.port"))) => {
                let field = if field == "filters.host" {
                    "server.host"
                } else {
                    "server.port"
                };
                CommandError::problem(field, "invalid", "This filter server cannot be used.")
            }
            _ => mail_error(&e),
        })?;
    view_of(host, saved).await
}

/// Removes the account in a task of its own that neither a closed window nor
/// app exit cuts off. The engine deletes the saved passwords first (the
/// Credential Manager store checks each delete) and the downloaded mail only
/// after that; if a password cannot be deleted, nothing is removed and this
/// fails.
///
/// Counted like the other account commands ([`MailHost::hit_check`]). The
/// removal holds the password lock, so a password change or Server Settings
/// save in progress finishes first and cannot write a password after the
/// account's passwords were deleted; the account is forgotten (its epoch
/// bumped) under the same lock.
async fn remove(host: &MailHost, args: AccountArgs) -> Result<(), CommandError> {
    host.hit_check()?;
    let account = id(args.account_id)?;
    let mail = host.mail()?;
    let guard = host.in_flight().start();
    let task_host = host.clone();
    let task = tokio::spawn(async move {
        let _guard = guard;
        let _passwords = task_host.lock_passwords().await;
        let result = mail.remove_account(account).await;
        if result.is_ok() {
            task_host.forget_account(account);
        }
        result
    });
    match task.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(mail_error(&e)),
        Err(_) => Err(CommandError::internal()),
    }
}

/// Every error the account commands build, for the contract test.
#[cfg(test)]
pub(super) fn example_errors() -> Vec<CommandError> {
    let mail = |code, message: &str| MailError {
        retry_after: None,
        picture: None,
        code,
        message: message.to_owned(),
        field: Some("imap.host"),
        rejected: Vec::new(),
        auth: None,
        forward: Vec::new(),
    };
    let mut all = vec![
        check_stopped(),
        server_change_declined(),
        half_added(),
        rejected(Purpose::Add),
        rejected(Purpose::ChangePassword),
        smtp_rejected(Purpose::Add, false),
        smtp_rejected(Purpose::ChangePassword, false),
        smtp_rejected(Purpose::Add, true),
        saved_rejected(MailServer::Imap),
        saved_rejected(MailServer::Smtp),
        try_later(),
        CommandError::problem("email", "duplicate", "x"),
    ];
    for code in [
        MailCode::AuthenticationFailed,
        MailCode::ConnectionFailed,
        MailCode::Timeout,
        MailCode::ServerRejected,
        MailCode::InvalidInput,
        MailCode::Busy,
        MailCode::Internal,
    ] {
        all.push(save_error(&mail(code, "x")));
        for kind in [
            VerifyFailureKind::BeforeCredentials,
            VerifyFailureKind::Rejected,
            VerifyFailureKind::Unavailable,
            VerifyFailureKind::NoAnswer,
        ] {
            let failure = VerifyFailure {
                error: mail(code, "x"),
                kind,
            };
            all.push(verify_error(&failure, Purpose::Add));
            all.push(smtp_verify_error(&failure, Purpose::ChangePassword, false));
            all.push(server_check_error(MailServer::Imap, &failure));
            all.push(server_check_error(MailServer::Smtp, &failure));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The saved Mailcow account of `ada@example.org` with its servers moved to
    /// `imap` and `smtp` (ports and security kept).
    fn host_change(imap: &str, smtp: &str) -> Option<HostChange> {
        let saved = AccountConfig::mailcow("Ada", "ada@example.org", "mail.example.org");
        let to = |e: &ServerEndpoint, host: &str| Endpoint {
            host: host.to_owned(),
            ..Endpoint::from(e)
        };
        HostChange::between(&saved, &to(&saved.imap, imap), &to(&saved.smtp, smtp))
    }

    #[test]
    fn the_confirmation_shows_each_old_and_new_host_on_a_line_of_its_own() {
        assert_eq!(host_change("MAIL.example.org.", "mail.example.org"), None);

        let both = host_change("imap.evil.example", "smtp.evil.example").unwrap();
        assert_eq!(both.title(), "Sign In To A New Mail Server?");
        assert_eq!(
            both.text(),
            "The Server Settings for ada@example.org name a new mail server. WeMailIt will \
             sign in there with the password saved for this account.\n\n\
             Incoming server, saved:\nmail.example.org\n\
             Incoming server, new:\nimap.evil.example\n\n\
             Outgoing server, saved:\nmail.example.org\n\
             Outgoing server, new:\nsmtp.evil.example\n\n\
             Go on only if you made this change yourself and trust this server."
        );

        let outgoing = host_change("mail.example.org", "smtp.evil.example").unwrap();
        assert_eq!(outgoing.imap, None);
        let text = outgoing.text();
        assert!(!text.contains("Incoming"), "{text}");
        assert!(
            text.contains("\n\nOutgoing server, saved:\nmail.example.org\nOutgoing server, new:\nsmtp.evil.example\n\n"),
            "{text}"
        );
        // Every host stands alone on its line, never inside a sentence.
        for host in ["mail.example.org", "smtp.evil.example"] {
            assert!(text.lines().any(|l| l == host), "{host}: {text}");
            assert!(
                !text.lines().any(|l| l != host && l.contains(host)),
                "{host}: {text}"
            );
        }
    }

    #[test]
    fn a_new_host_longer_than_the_dialog_shows_is_a_field_problem() {
        let fits = format!("{}.example", "a".repeat(MAX_CONFIRMED_HOST_CHARS - 8));
        assert_eq!(fits.len(), MAX_CONFIRMED_HOST_CHARS);
        assert!(host_change(&fits, &fits).unwrap().check_lengths().is_ok());

        let long = format!("{}.example", "a".repeat(MAX_CONFIRMED_HOST_CHARS - 7));
        let err = host_change(&long, "mail.example.org")
            .unwrap()
            .check_lengths()
            .unwrap_err();
        assert_eq!(err.status, 422);
        let fields: Vec<(String, String)> = err
            .fields
            .unwrap()
            .into_iter()
            .map(|f| (f.field, f.code))
            .collect();
        assert_eq!(fields, [("imap.host".to_owned(), "too_long".to_owned())]);
        let err = host_change(&long, &long)
            .unwrap()
            .check_lengths()
            .unwrap_err();
        let fields: Vec<String> = err.fields.unwrap().into_iter().map(|f| f.field).collect();
        assert_eq!(fields, ["imap.host", "smtp.host"]);
    }

    #[test]
    fn hosts_and_addresses_are_checked_like_the_server() {
        assert_eq!(
            parse_host(" Mail.Example.COM. ").as_deref(),
            Some("mail.example.com")
        );
        assert_eq!(parse_host("::ffff:10.0.0.1").as_deref(), Some("10.0.0.1"));
        for bad in [
            "https://mail.example.com",
            "mail example",
            "127.1",
            "0x7f000001",
            "a/b",
            "",
        ] {
            assert_eq!(parse_host(bad), None, "{bad}");
        }
        assert_eq!(
            normalize_email(" Ada@Example.ORG ").as_deref(),
            Some("ada@example.org")
        );
        for bad in [
            "ada",
            "ada@",
            "@example.org",
            "a b@example.org",
            "ada@example",
            "ada@1.2",
        ] {
            assert_eq!(normalize_email(bad), None, "{bad}");
        }
    }

    fn add_args(value: serde_json::Value) -> AddArgs {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn add_settings_default_to_the_mailcow_layout_and_are_validated() {
        let config = add_config(&add_args(serde_json::json!({
            "displayName": " Ada ", "email": "Ada@Example.org", "password": "pw"
        })))
        .unwrap();
        assert_eq!(config.display_name, "Ada");
        assert_eq!(config.email, "ada@example.org");
        assert_eq!(config.imap.fingerprint(), "tls://mail.example.org:993");
        assert_eq!(config.smtp.fingerprint(), "starttls://mail.example.org:587");
        assert_eq!(kind_of(&config), AccountKind::Mailcow);
        // Detect Settings without servers typed in: a Mailcow account.
        assert!(config.made_for_mailcow);

        let manual = add_config(&add_args(serde_json::json!({
            "displayName": "Ada", "email": "ada@example.org", "password": "pw",
            "imap": { "host": "192.168.1.10", "port": 143, "security": "starttls" },
            "smtp": { "host": "smtp.example.org", "port": 465, "security": "tls" }
        })))
        .unwrap();
        assert_eq!(manual.imap.fingerprint(), "starttls://192.168.1.10:143");
        assert_eq!(kind_of(&manual), AccountKind::Imap);
        assert!(!manual.made_for_mailcow);
        // Servers typed in, even in the Mailcow layout, are not known to be
        // a Mailcow server.
        let typed = add_config(&add_args(serde_json::json!({
            "displayName": "Ada", "email": "ada@example.org", "password": "pw",
            "imap": { "host": "mail.example.org", "port": 993, "security": "tls" },
            "smtp": { "host": "mail.example.org", "port": 587, "security": "starttls" }
        })))
        .unwrap();
        assert!(!typed.made_for_mailcow);

        let err = add_config(&add_args(serde_json::json!({
            "displayName": "", "email": "nope", "password": "",
            "imap": { "host": "169.254.169.254", "port": 0, "security": "tls" },
            "smtp": { "host": "https://x", "port": 587, "security": "starttls" }
        })))
        .unwrap_err();
        let fields: Vec<(String, String)> = err
            .fields
            .unwrap()
            .into_iter()
            .map(|f| (f.field, f.code))
            .collect();
        let expected = [
            ("displayName", "required"),
            ("email", "invalid"),
            ("password", "required"),
            ("imap.host", "metadata"),
            ("imap.port", "invalid"),
            ("smtp.host", "invalid"),
        ];
        assert_eq!(
            fields,
            expected
                .iter()
                .map(|(f, c)| ((*f).to_owned(), (*c).to_owned()))
                .collect::<Vec<_>>()
        );
        // One server without the other.
        let err = add_config(&add_args(serde_json::json!({
            "displayName": "Ada", "email": "ada@example.org", "password": "pw",
            "imap": { "host": "imap.example.org", "port": 993, "security": "tls" }
        })))
        .unwrap_err();
        assert_eq!(err.fields.unwrap()[0].field, "smtp");
    }

    #[test]
    fn arguments_refuse_plain_text_and_unknown_fields_and_hide_passwords() {
        let plain = serde_json::from_value::<AddArgs>(serde_json::json!({
            "displayName": "Ada", "email": "ada@example.org", "password": "pw",
            "imap": { "host": "x.example", "port": 143, "security": "none" },
            "smtp": { "host": "x.example", "port": 25, "security": "starttls" }
        }));
        assert!(plain.is_err());
        let extra = serde_json::from_value::<ChangePasswordArgs>(serde_json::json!({
            "accountId": 1, "password": "pw", "path": "C:\\x"
        }));
        assert!(extra.is_err());
        let args = serde_json::from_value::<ChangePasswordArgs>(serde_json::json!({
            "accountId": 1, "password": "hunter2", "smtpPassword": "hunter3"
        }))
        .unwrap();
        let printed = format!("{args:?}");
        assert!(!printed.contains("hunter"), "{printed}");
    }

    #[test]
    fn statuses_follow_the_failure() {
        let err = |code| MailError {
            retry_after: None,
            picture: None,
            code,
            message: "x".into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        assert_eq!(
            AccountStatus::after_failure(&err(MailCode::AuthenticationFailed)),
            Some(AccountStatus::PasswordNeeded)
        );
        assert_eq!(
            AccountStatus::after_failure(&err(MailCode::Timeout)),
            Some(AccountStatus::CannotConnect)
        );
        assert_eq!(AccountStatus::after_failure(&err(MailCode::Busy)), None);
    }

    #[test]
    fn check_errors_carry_a_field_and_no_server_text() {
        let failure = |code, kind, message: &str| VerifyFailure {
            error: MailError {
                retry_after: None,
                picture: None,
                code,
                message: message.to_owned(),
                field: None,
                rejected: Vec::new(),
                auth: None,
                forward: Vec::new(),
            },
            kind,
        };
        let secret = "server said hunter2 at 10.1.2.3";
        let cases = [
            (
                failure(
                    MailCode::AuthenticationFailed,
                    VerifyFailureKind::Rejected,
                    secret,
                ),
                "password",
                "rejected",
            ),
            (
                failure(
                    MailCode::ServerRejected,
                    VerifyFailureKind::Unavailable,
                    secret,
                ),
                "form",
                "try_later",
            ),
            (
                failure(
                    MailCode::ConnectionFailed,
                    VerifyFailureKind::BeforeCredentials,
                    "Could not connect to the mail server. The server name was not found.",
                ),
                "imap.host",
                "name_not_found",
            ),
            (
                failure(MailCode::Timeout, VerifyFailureKind::NoAnswer, secret),
                "imap.host",
                "no_answer",
            ),
        ];
        for (f, field, code) in cases {
            let err = verify_error(&f, Purpose::Add);
            let fields = err.fields.clone().unwrap();
            assert_eq!(
                (fields[0].field.as_str(), fields[0].code.as_str()),
                (field, code)
            );
            let json = serde_json::to_string(&err).unwrap();
            assert!(
                !json.contains("hunter2") && !json.contains("10.1.2.3"),
                "{json}"
            );
        }
        let smtp = save_error(&MailError {
            retry_after: None,
            picture: None,
            code: MailCode::ConnectionFailed,
            message: "Could not connect to the mail server.".into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        });
        assert_eq!(smtp.fields.unwrap()[0].field, "smtp.host");
    }
}
