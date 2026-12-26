//! Server configuration types (general settings, mail server, sign-in methods), their
//! JSON shapes, defaults and server-side validation.
//!
//! The options and defaults mirror the approved First Time Setup design
//! (`design/mockups/first-time-setup.html`, "Web Server Setup"). The same request
//! types are accepted by `POST /setup/complete` and the `/admin/settings/...`
//! endpoints, so the two can never drift apart.
//!
//! Secrets (SSO client secrets, the Mailcow API key, passwords) are
//! [`SecretString`]s: deserialisable, never serialisable, `[redacted]` in `Debug`,
//! zeroed on drop. Responses only say whether a secret is set.

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use zeroize::Zeroizing;

// ---------------------------------------------------------------------------
// Secrets and helpers
// ---------------------------------------------------------------------------

/// A secret received in a request. Write-only: it has no `Serialize` impl.
#[derive(Clone, Default)]
pub struct SecretString(Zeroizing<String>);

impl SecretString {
    /// Wraps a value (tests and internal use).
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The plaintext. Keep the borrow short and never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// A zeroizing copy of the plaintext, for moving into a blocking task.
    pub fn to_zeroizing(&self) -> Zeroizing<String> {
        self.0.clone()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| Self(Zeroizing::new(s)))
    }
}

/// Distinguishes a missing field (`None`) from an explicit `null` (`Some(None)`).
///
/// The nested option is the standard serde idiom for "absent / null / value" and is
/// converted to [`SecretChange`] immediately during validation.
#[allow(clippy::option_option)]
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// One problem with one field of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldError {
    /// Path of the field in the request body, e.g.
    /// `signInMethods.singleSignOn.providers[0].issuer`.
    #[schema(example = "administrator.password")]
    pub field: String,
    /// Machine-readable reason, e.g. `required`, `too_short`, `invalid`.
    #[schema(example = "too_short")]
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Collects [`FieldError`]s while validating a request.
#[derive(Debug, Default)]
pub struct Errors(Vec<FieldError>);

impl Errors {
    /// Records a problem.
    pub fn add(&mut self, field: impl Into<String>, code: &str, message: impl Into<String>) {
        self.0.push(FieldError {
            field: field.into(),
            code: code.to_owned(),
            message: message.into(),
        });
    }

    /// Whether nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The recorded problems.
    pub fn into_vec(self) -> Vec<FieldError> {
        self.0
    }

    /// `Ok(value)` if nothing was recorded, else the problems.
    ///
    /// # Errors
    ///
    /// The recorded problems.
    pub fn finish<T>(self, value: T) -> Result<T, Vec<FieldError>> {
        if self.0.is_empty() {
            Ok(value)
        } else {
            Err(self.0)
        }
    }
}

// ---------------------------------------------------------------------------
// Field rules
// ---------------------------------------------------------------------------

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// Trimmed display text of 1..=`max` characters without control characters.
pub fn text(errors: &mut Errors, field: &str, value: &str, max: usize) -> String {
    let v = value.trim();
    if v.is_empty() {
        errors.add(field, "required", "Enter a value.");
    } else if v.chars().count() > max {
        errors.add(field, "too_long", format!("Use at most {max} characters."));
    } else if has_control(v) {
        errors.add(field, "invalid", "Remove control characters.");
    }
    v.to_owned()
}

/// A DNS host name (lowercased, trailing dot removed) or an IP address (in its
/// canonical form, e.g. `::ffff:10.0.0.1` becomes `10.0.0.1`).
///
/// Names that resolvers would treat as numeric IPv4 addresses are refused, because
/// they would bypass checks that look at the text: a last label of only digits
/// (`1234`, `127.1`, `10.0.0.010`) or a name made only of numbers and `0x` hex
/// numbers (`0x7f000001`). Real top-level domains are never numeric. Where these
/// hosts are later connected to, the engine's connection policy vets the resolved
/// addresses; this only keeps the stored text unambiguous.
pub fn parse_host(value: &str) -> Option<String> {
    let v = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = v.parse::<IpAddr>() {
        return Some(ip.to_canonical().to_string());
    }
    (is_dns_name(&v) && !looks_numeric(&v)).then_some(v)
}

/// Whether a host name would be read as a number by `inet_aton`-style resolvers.
fn looks_numeric(v: &str) -> bool {
    let number = |l: &str| {
        let hex = l.strip_prefix("0x");
        match hex {
            Some(h) => h.bytes().all(|b| b.is_ascii_hexdigit()),
            None => !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()),
        }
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

fn host(errors: &mut Errors, field: &str, value: &str) -> String {
    if value.trim().is_empty() {
        errors.add(field, "required", "Enter a host name.");
        return String::new();
    }
    if let Some(h) = parse_host(value) {
        if h.parse::<IpAddr>()
            .is_ok_and(wemailit_core::is_cloud_metadata)
        {
            metadata_refused(errors, field);
        }
        h
    } else {
        errors.add(
            field,
            "invalid",
            "Enter a host name such as mail.example.com, without https:// or a path.",
        );
        value.trim().to_owned()
    }
}

/// An email domain: a DNS name with at least one dot, lowercased, leading `@` removed.
pub fn parse_domain(value: &str) -> Option<String> {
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

fn domains(errors: &mut Errors, field: &str, values: &[String]) -> Vec<String> {
    if values.len() > 100 {
        errors.add(field, "too_many", "List at most 100 domains.");
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, d) in values.iter().enumerate() {
        match parse_domain(d) {
            Some(d) => {
                if seen.insert(d.clone()) {
                    out.push(d);
                }
            }
            None => errors.add(
                format!("{field}[{i}]"),
                "invalid",
                "Enter a domain such as example.com.",
            ),
        }
    }
    out
}

/// Normalises an email address (trimmed, ASCII letters lowercased) if it looks
/// valid: one `@`, a local part of 1..=64 characters without spaces, quotes or
/// control characters, and a domain accepted by [`parse_domain`] (ASCII only). At
/// most 254 characters.
///
/// Only ASCII letters are folded: Unicode case rules would turn other characters
/// into ASCII ones (the Kelvin sign `K`, U+212A, becomes `k`), so a different
/// address would name an existing person. A non-ASCII local part is accepted only
/// when it has no upper or title case letters (it is then unchanged by Unicode
/// lowercasing too, so addresses stored by earlier versions, which lowercased
/// with Unicode rules, still match); otherwise the address is refused rather than
/// silently read as another one. Single sign-on refuses non-ASCII addresses
/// altogether ([`is_ascii_email`]).
pub fn normalize_email(value: &str) -> Option<String> {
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

/// Whether a normalised address is ASCII only. Single sign-on creates and
/// re-links people only with such addresses.
pub fn is_ascii_email(normalized: &str) -> bool {
    normalized.is_ascii()
}

fn https_url(errors: &mut Errors, field: &str, value: &str) -> Option<url::Url> {
    let v = value.trim();
    if v.is_empty() {
        errors.add(field, "required", "Enter an https:// address.");
        return None;
    }
    let Ok(u) = url::Url::parse(v) else {
        errors.add(field, "invalid", "Enter a full https:// address.");
        return None;
    };
    if u.scheme() != "https" || u.host_str().is_none_or(str::is_empty) {
        errors.add(field, "insecure", "The address must start with https://.");
        return None;
    }
    if !u.username().is_empty() || u.password().is_some() {
        errors.add(
            field,
            "invalid",
            "The address must not contain a user name or password.",
        );
        return None;
    }
    if u.fragment().is_some() {
        errors.add(
            field,
            "invalid",
            "The address must not contain a # fragment.",
        );
        return None;
    }
    let literal = match u.host() {
        Some(url::Host::Ipv4(a)) => Some(IpAddr::V4(a)),
        Some(url::Host::Ipv6(a)) => Some(IpAddr::V6(a)),
        _ => None,
    };
    if literal.is_some_and(wemailit_core::is_cloud_metadata) {
        metadata_refused(errors, field);
        return None;
    }
    Some(u)
}

/// A cloud metadata address is never a mail server or an identity provider.
fn metadata_refused(errors: &mut Errors, field: &str) {
    errors.add(
        field,
        "not_allowed",
        "This is a cloud metadata address, not a server WeMailIt may connect to.",
    );
}

// ---------------------------------------------------------------------------
// General settings
// ---------------------------------------------------------------------------

/// Default language for setup and everyone on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
pub enum Language {
    /// English (United States).
    #[default]
    #[serde(rename = "en-US")]
    EnUs,
    /// English (United Kingdom).
    #[serde(rename = "en-GB")]
    EnGb,
    /// Deutsch.
    #[serde(rename = "de")]
    De,
    /// Español.
    #[serde(rename = "es")]
    Es,
    /// Français.
    #[serde(rename = "fr")]
    Fr,
    /// Nederlands.
    #[serde(rename = "nl")]
    Nl,
}

/// Default theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// Server-wide defaults chosen on the Welcome step, and the switch for
/// sending and waking mail while people are signed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneralSettings {
    /// Default language. Default `en-US`.
    #[serde(default)]
    pub language: Language,
    /// Default theme. Default `system`.
    #[serde(default)]
    pub theme: Theme,
    /// Send And Wake Mail While People Are Signed Out
    /// (design/mockups/send-later-snooze.html D31): this server sends
    /// scheduled messages and wakes snoozed mail with the saved mailbox
    /// password. Off: Send Later and Snooze are hidden in the web app and
    /// what is waiting shows "Paused By Your Administrator" (nothing is
    /// sent or woken by itself). Default on; left out means on.
    #[serde(default = "default_true")]
    pub send_while_away: bool,
}

fn default_true() -> bool {
    true
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            theme: Theme::default(),
            send_while_away: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Mail server
// ---------------------------------------------------------------------------

/// Connection security. Plain-text connections are not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransportSecurity {
    /// Implicit TLS (IMAP 993, SMTP 465).
    Tls,
    /// STARTTLS (IMAP 143, SMTP 587). Mandatory: refused if the server does not offer it.
    Starttls,
}

/// A server address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Endpoint {
    /// Host name or IP address, without scheme or path.
    #[schema(example = "imap.example.org")]
    pub host: String,
    /// TCP port, 1–65535.
    #[schema(example = 993, minimum = 1, maximum = 65535)]
    pub port: u16,
    /// `tls` or `starttls`.
    pub security: TransportSecurity,
}

fn endpoint(errors: &mut Errors, field: &str, e: &Endpoint) -> Endpoint {
    let host = host(errors, &format!("{field}.host"), &e.host);
    if e.port == 0 {
        errors.add(
            format!("{field}.port"),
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

/// The mail server, as entered on the Mail Server step.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MailServerInput {
    /// A Mailcow server: settings are detected from the host name.
    #[serde(rename_all = "camelCase")]
    Mailcow {
        /// The Mailcow host name (as used for its admin page), without `https://`.
        #[schema(example = "mail.example.com")]
        host: String,
        /// Optional Mailcow API key. Write-only. When updating: omit to keep the
        /// stored key, `null` to remove it, a string to replace it.
        #[serde(default, deserialize_with = "double_option")]
        #[schema(value_type = Option<String>, format = Password, write_only)]
        api_key: Option<Option<SecretString>>,
        /// The administrator states that the mail server is on a private network:
        /// its host name may resolve to private addresses. Default `false`: a host
        /// name must resolve to public addresses only (an IP address entered as
        /// the host is always allowed exactly).
        #[serde(default)]
        private_network: bool,
    },
    /// Any IMAP and SMTP server, entered by hand.
    #[serde(rename_all = "camelCase")]
    Other {
        /// IMAP server.
        imap: Endpoint,
        /// SMTP submission server.
        smtp: Endpoint,
        /// Optional ManageSieve host (port 4190).
        #[serde(default)]
        sieve_host: Option<String>,
        /// Optional CalDAV and CardDAV base URL (https only).
        #[serde(default)]
        dav_url: Option<String>,
        /// The administrator states that the mail servers are on a private
        /// network: their host names may resolve to private addresses. Default
        /// `false`: host names must resolve to public addresses only (an IP
        /// address entered as a host is always allowed exactly).
        #[serde(default)]
        private_network: bool,
    },
}

impl MailServerInput {
    /// Whether the administrator states that the mail server is on a private
    /// network.
    pub fn private_network(&self) -> bool {
        match self {
            Self::Mailcow {
                private_network, ..
            }
            | Self::Other {
                private_network, ..
            } => *private_network,
        }
    }
}

/// What to do with a stored secret on update.
#[derive(Debug, Clone)]
pub enum SecretChange {
    /// Leave it as it is.
    Keep,
    /// Delete it.
    Remove,
    /// Store this value.
    Set(SecretString),
}

/// A validated mail server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailServer {
    /// Mailcow at `host`.
    Mailcow {
        /// Host name.
        host: String,
    },
    /// Hand-entered servers.
    Other {
        /// IMAP.
        imap: Endpoint,
        /// SMTP.
        smtp: Endpoint,
        /// ManageSieve host.
        sieve_host: Option<String>,
        /// DAV URL.
        dav_url: Option<String>,
    },
}

/// Validates a mail server. Returns the settings and what to do with the API key.
pub fn validate_mail_server(
    errors: &mut Errors,
    field: &str,
    input: &MailServerInput,
) -> (MailServer, SecretChange) {
    match input {
        MailServerInput::Mailcow {
            host: h, api_key, ..
        } => {
            let host = host(errors, &format!("{field}.host"), h);
            let change = match api_key {
                None => SecretChange::Keep,
                Some(None) => SecretChange::Remove,
                Some(Some(k)) if k.expose().trim().is_empty() => SecretChange::Remove,
                Some(Some(k)) => {
                    let k = k.expose().trim();
                    if k.chars().count() > 512 || has_control(k) {
                        errors.add(
                            format!("{field}.apiKey"),
                            "invalid",
                            "The API key is too long or contains control characters.",
                        );
                    }
                    SecretChange::Set(SecretString::new(k))
                }
            };
            (MailServer::Mailcow { host }, change)
        }
        MailServerInput::Other {
            imap,
            smtp,
            sieve_host,
            dav_url,
            ..
        } => {
            let imap = endpoint(errors, &format!("{field}.imap"), imap);
            let smtp = endpoint(errors, &format!("{field}.smtp"), smtp);
            let sieve_host = sieve_host
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| host(errors, &format!("{field}.sieveHost"), s));
            let dav_url = dav_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(|s| https_url(errors, &format!("{field}.davUrl"), s))
                .map(String::from);
            (
                MailServer::Other {
                    imap,
                    smtp,
                    sieve_host,
                    dav_url,
                },
                SecretChange::Remove,
            )
        }
    }
}

/// The stored mail server as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MailServerView {
    /// Mailcow.
    #[serde(rename_all = "camelCase")]
    Mailcow {
        /// Host name.
        host: String,
        /// Whether a Mailcow API key is stored. The key itself is never returned.
        api_key_set: bool,
        /// Whether the administrator stated that the server is on a private
        /// network.
        private_network: bool,
    },
    /// Hand-entered servers.
    #[serde(rename_all = "camelCase")]
    Other {
        /// IMAP.
        imap: Endpoint,
        /// SMTP.
        smtp: Endpoint,
        /// ManageSieve host.
        sieve_host: Option<String>,
        /// DAV URL.
        dav_url: Option<String>,
        /// Whether the administrator stated that the servers are on a private
        /// network.
        private_network: bool,
    },
}

// ---------------------------------------------------------------------------
// Sign-in methods
// ---------------------------------------------------------------------------

/// Who must use two-step verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TwoStepPolicy {
    /// Administrators only.
    AdministratorsOnly,
    /// Everyone.
    Everyone,
    /// Optional for everyone, administrators too (default).
    #[default]
    Optional,
}

impl TwoStepPolicy {
    /// Whether this rule asks fewer people than `before` (loosening it needs
    /// "Confirm It Is You"; making it stricter does not).
    pub fn looser_than(self, before: Self) -> bool {
        let strict = |p: Self| match p {
            Self::Optional => 0,
            Self::AdministratorsOnly => 1,
            Self::Everyone => 2,
        };
        strict(self) < strict(before)
    }
}

fn yes() -> bool {
    true
}

/// Local Accounts: accounts created and managed inside WeMailIt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalAccountsSettings {
    /// Whether people can sign in with a WeMailIt password.
    pub enabled: bool,
    /// Allow self-registration. Default `false` (only administrators create accounts).
    #[serde(default)]
    pub self_registration: bool,
    /// When self-registration is on, only addresses at these domains may register.
    /// Empty: any address. Default empty.
    #[serde(default)]
    #[schema(example = json!(["example.com"]))]
    pub self_registration_domains: Vec<String>,
    /// Who must use two-step verification. Default `optional`.
    #[serde(default)]
    pub two_step_policy: TwoStepPolicy,
}

/// Which server Mailbox Login checks passwords against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailboxServerChoice {
    /// The server from the Mail Server step (default).
    #[default]
    MailServer,
    /// A different IMAP server, given in `customImap`.
    Custom,
}

/// Mailbox Login: sign in with an email address and mailbox password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailboxLoginSettings {
    /// Whether Mailbox Login is on.
    pub enabled: bool,
    /// Which server checks the password. Default `mail_server`.
    #[serde(default)]
    pub server: MailboxServerChoice,
    /// The IMAP server when `server` is `custom`.
    #[serde(default)]
    pub custom_imap: Option<Endpoint>,
    /// Only addresses at these domains can use Mailbox Login. Empty: every mailbox on
    /// the mail server. Default empty.
    #[serde(default)]
    #[schema(example = json!(["example.com", "example.org"]))]
    pub allowed_domains: Vec<String>,
    /// Create the WeMailIt account and add the mailbox on first sign-in. Default `true`.
    #[serde(default = "yes")]
    pub auto_add_mailbox: bool,
}

/// Supported identity provider presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SsoProviderType {
    /// Authentik.
    Authentik,
    /// Keycloak.
    Keycloak,
    /// Microsoft Entra ID.
    EntraId,
    /// Google (fixed issuer `https://accounts.google.com`).
    Google,
    /// Any `OpenID` Connect provider.
    Generic,
}

/// Google's fixed issuer.
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";

impl SsoProviderType {
    /// The preset's default email claim.
    pub fn default_email_claim(self) -> &'static str {
        match self {
            Self::EntraId => "preferred_username",
            _ => "email",
        }
    }
}

/// What happens when someone signs in through SSO for the first time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewPeoplePolicy {
    /// Anyone the provider lets in gets an account (default).
    #[default]
    CreateAutomatically,
    /// Only people an administrator has added.
    AdministratorAddedOnly,
    /// Only people in the provider's users group or its administrators group,
    /// checked at every sign-in (the ID token's `groups` claim). New people in a
    /// group get an account.
    GroupMembers,
}

/// How people who sign in with a provider get their Mailcow mailbox
/// (design/mockups/single-sign-on-mail.html).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailAccess {
    /// An administrator connects each person's mailbox (default).
    #[default]
    Ask,
    /// The mailbox with the person's address is connected when they sign in.
    /// This trusts every address the provider sends, verified or not.
    Automatic,
    /// Nobody gets a mailbox this way.
    Off,
}

/// Automatically opens the mail of whoever has an address at the provider, so an
/// administrator has to say that nobody chooses their own there. `pf`: the
/// provider's field path.
pub(crate) fn require_trusted_addresses(errors: &mut Errors, pf: &str, trusted: bool) {
    if !trusted {
        errors.add(
            format!("{pf}.mailAddressesTrusted"),
            "required",
            "Confirm that people cannot change or choose their own email address there.",
        );
    }
}

fn default_scopes() -> Vec<String> {
    vec!["openid".into(), "email".into(), "profile".into()]
}

/// One `OpenID` Connect provider, as sent by the client.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SsoProviderInput {
    /// Id of an existing provider to update; omit to add a new one. Not accepted
    /// during setup.
    #[serde(default)]
    pub id: Option<String>,
    /// Provider preset.
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// Shown as "Sign In With …". 1–64 characters.
    #[schema(example = "Example SSO")]
    pub button_name: String,
    /// Issuer or discovery URL (https). Omit for Google. A trailing
    /// `/.well-known/openid-configuration` is removed.
    #[serde(default)]
    #[schema(example = "https://sso.example.com/application/o/wemailit/")]
    pub issuer: Option<String>,
    /// OAuth client id.
    #[schema(example = "wemailit")]
    pub client_id: String,
    /// OAuth client secret. Write-only. Required for new providers; omit or `null` to
    /// keep the stored secret of an existing provider.
    #[serde(default)]
    #[schema(value_type = Option<String>, format = Password, write_only)]
    pub client_secret: Option<SecretString>,
    /// Requested scopes; must include `openid`. Default `["openid","email","profile"]`.
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
    /// Claim holding the email address. Default `email` (`preferred_username` for
    /// Entra ID). `email_verified` vouches only for the `email` claim: with
    /// another claim and `requireVerifiedEmail`, a new person is created only
    /// when the `email` claim holds the same address. Re-linking always uses the
    /// `email` claim. Changing it on an existing provider needs a fresh "Confirm
    /// It Is You" and withdraws its permissions to re-link.
    #[serde(default)]
    pub email_claim: Option<String>,
    /// Administrators group. Optional. Whoever the provider says is in it (the
    /// ID token's `groups` claim, compared exactly) becomes an administrator when
    /// they sign in with it, and stops being one at their next sign-in after they
    /// leave it. Not somebody with a WeMailIt password. Changing it on an existing
    /// provider needs a fresh "Confirm It Is You" and takes the role from
    /// everyone who had it through the old group.
    #[serde(default)]
    pub admin_group: Option<String>,
    /// Users group: with `newPeople` `group_members` (then required), whoever the
    /// provider says is in it can sign in with it. Compared exactly, like the
    /// administrators group; other choices ignore it. For an existing provider,
    /// omit or `null` keeps the stored one and an empty string removes it.
    /// Changing it there needs a fresh "Confirm It Is You".
    #[serde(default)]
    pub users_group: Option<String>,
    /// Default `create_automatically`. Changing it on an existing provider needs
    /// a fresh "Confirm It Is You".
    #[serde(default)]
    pub new_people: NewPeoplePolicy,
    /// Refuse creating a person unless the provider marks the address verified
    /// (`email_verified` for the `email` claim; see `emailClaim`). Default
    /// `true`. Changing it on an existing provider needs a fresh "Confirm It Is
    /// You".
    #[serde(default = "yes")]
    pub require_verified_email: bool,
    /// The administrator states that this provider is on a private network: the
    /// issuer's host name (on the issuer's port only) may resolve to private,
    /// loopback or link-local addresses, never to cloud metadata addresses.
    /// Default `false`; the web client never sends it. Addresses of other hosts
    /// or ports named by the discovery document must always be public.
    #[serde(default)]
    pub private_network: bool,
    /// How people who sign in with it get their mailbox. Omit or `null` to keep
    /// the stored value (`ask` for a new provider). `automatic` on an existing
    /// provider needs a fresh "Confirm It Is You".
    #[serde(default)]
    pub mail_access: Option<MailAccess>,
    /// Accept that WeMailIt trusts every email address the provider sends: people
    /// cannot change or choose their own there. Must be `true` when `mailAccess`
    /// becomes `automatic`; otherwise it is not needed. Default `false`.
    #[serde(default)]
    pub mail_addresses_trusted: bool,
    /// Optional, for an existing provider on `PUT /admin/settings/sign-in`: the
    /// provider's `version` from `GET /admin/single-sign-on` when the settings
    /// were read. If the provider (or "Allow Administrators") changed since,
    /// the save is refused with `409 conflict` and nothing is saved, instead of
    /// silently undoing that change. Ignored for a new provider and in setup.
    #[serde(default)]
    pub version: Option<String>,
}

/// Single Sign-On settings as sent by the client.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SingleSignOnInput {
    /// Whether SSO is on.
    pub enabled: bool,
    /// Providers, in button order. At most 10. At least one when enabled.
    #[serde(default)]
    pub providers: Vec<SsoProviderInput>,
    /// Let administrators sign in through single sign-on. Default `false`: a
    /// single sign-on identity linked to an administrator is refused, except one
    /// who is an administrator through that provider's administrators group.
    /// Turning it on needs a fresh "Confirm It Is You".
    #[serde(default)]
    pub allow_administrators: bool,
    /// Accept that this change deletes single sign-on identity links. Changing
    /// an existing provider's issuer (other than a trailing `/`) or client id,
    /// or removing a provider, deletes that provider's links: the people stay,
    /// but cannot sign in with single sign-on until an administrator allows them
    /// to re-link (`/admin/single-sign-on`; not possible for a removed
    /// provider). Without `true` such a
    /// change is refused with `409 conflict` saying how many links it would
    /// remove. Default `false`; ignored when no link would be removed.
    #[serde(default)]
    pub remove_identity_links: bool,
}

/// All sign-in methods as sent by the client.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignInMethodsInput {
    /// Local Accounts.
    pub local_accounts: LocalAccountsSettings,
    /// Mailbox Login.
    pub mailbox_login: MailboxLoginSettings,
    /// Single Sign-On.
    pub single_sign_on: SingleSignOnInput,
}

/// A validated SSO provider.
#[derive(Debug, Clone)]
pub struct SsoProvider {
    /// Existing provider id, if updating.
    pub existing_id: Option<String>,
    /// Preset.
    pub provider_type: SsoProviderType,
    /// Button name.
    pub button_name: String,
    /// Normalised issuer URL.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// New client secret, if one was sent.
    pub client_secret: Option<SecretString>,
    /// Scopes.
    pub scopes: Vec<String>,
    /// Email claim.
    pub email_claim: String,
    /// Admin group.
    pub admin_group: Option<String>,
    /// Users group.
    pub users_group: Option<String>,
    /// New people policy.
    pub new_people: NewPeoplePolicy,
    /// Require verified email.
    pub require_verified_email: bool,
    /// The issuer's host may resolve to private addresses.
    pub private_network: bool,
    /// How its people get their mailbox; `None` keeps the stored value.
    pub mail_access: Option<MailAccess>,
    /// The administrator vouches for the addresses it sends.
    pub mail_addresses_trusted: bool,
}

/// Validated sign-in configuration.
#[derive(Debug, Clone)]
pub struct SignInConfig {
    /// Local Accounts.
    pub local: LocalAccountsSettings,
    /// Mailbox Login.
    pub mailbox: MailboxLoginSettings,
    /// Whether SSO is on.
    pub sso_enabled: bool,
    /// SSO providers in order.
    pub providers: Vec<SsoProvider>,
    /// Administrators may sign in through SSO.
    pub sso_allow_administrators: bool,
}

/// Maximum number of SSO providers.
pub const MAX_PROVIDERS: usize = 10;

/// Validates the sign-in methods.
///
/// `mail_server_configured` says whether a mail server is (or will be) set, which
/// Mailbox Login needs unless it names its own server. `existing_providers` lists ids
/// of stored providers; empty during setup.
pub fn validate_sign_in(
    errors: &mut Errors,
    field: &str,
    input: &SignInMethodsInput,
    mail_server_configured: bool,
    existing_providers: &[String],
) -> SignInConfig {
    let f = |s: &str| format!("{field}.{s}");

    // Local Accounts.
    let local_in = &input.local_accounts;
    let local = LocalAccountsSettings {
        enabled: local_in.enabled,
        self_registration: local_in.self_registration,
        self_registration_domains: domains(
            errors,
            &f("localAccounts.selfRegistrationDomains"),
            &local_in.self_registration_domains,
        ),
        two_step_policy: local_in.two_step_policy,
    };
    let mailbox = validate_mailbox_login(
        errors,
        &f("mailboxLogin"),
        &input.mailbox_login,
        mail_server_configured,
    );
    let sso = &input.single_sign_on;
    let providers = validate_providers(errors, &f("singleSignOn"), sso, existing_providers);

    if !local.enabled && !mailbox.enabled && !sso.enabled {
        errors.add(
            field,
            "no_method_enabled",
            "At least one sign-in method must stay on.",
        );
    }

    SignInConfig {
        local,
        mailbox,
        sso_enabled: sso.enabled,
        providers,
        sso_allow_administrators: sso.allow_administrators,
    }
}

fn validate_mailbox_login(
    errors: &mut Errors,
    field: &str,
    mb_in: &MailboxLoginSettings,
    mail_server_configured: bool,
) -> MailboxLoginSettings {
    let f = |s: &str| format!("{field}.{s}");
    let custom_imap = match (mb_in.server, &mb_in.custom_imap) {
        (MailboxServerChoice::Custom, Some(e)) => Some(endpoint(errors, &f("customImap"), e)),
        (MailboxServerChoice::Custom, None) => {
            errors.add(
                f("customImap"),
                "required",
                "Enter the IMAP server Mailbox Login should use.",
            );
            None
        }
        (MailboxServerChoice::MailServer, _) => None,
    };
    if mb_in.enabled && mb_in.server == MailboxServerChoice::MailServer && !mail_server_configured {
        errors.add(
            f("server"),
            "mail_server_required",
            "Mailbox Login needs a mail server. Set one on the Mail Server step, or choose a different server.",
        );
    }
    MailboxLoginSettings {
        enabled: mb_in.enabled,
        server: mb_in.server,
        custom_imap,
        allowed_domains: domains(errors, &f("allowedDomains"), &mb_in.allowed_domains),
        auto_add_mailbox: mb_in.auto_add_mailbox,
    }
}

fn validate_providers(
    errors: &mut Errors,
    field: &str,
    sso: &SingleSignOnInput,
    existing_providers: &[String],
) -> Vec<SsoProvider> {
    let f = |s: &str| format!("{field}.{s}");
    if sso.providers.len() > MAX_PROVIDERS {
        errors.add(
            f("providers"),
            "too_many",
            format!("Add at most {MAX_PROVIDERS} providers."),
        );
    }
    if sso.enabled && sso.providers.is_empty() {
        errors.add(
            f("providers"),
            "required",
            "Add at least one provider, or turn Single Sign-On off.",
        );
    }
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    sso.providers
        .iter()
        .take(MAX_PROVIDERS)
        .enumerate()
        .map(|(i, p)| {
            let pf = f(&format!("providers[{i}]"));
            let existing_id = p.id.clone();
            if let Some(id) = &existing_id {
                if !existing_providers.contains(id) {
                    errors.add(
                        format!("{pf}.id"),
                        "unknown",
                        "No provider with this id exists.",
                    );
                } else if !seen_ids.insert(id.clone()) {
                    errors.add(
                        format!("{pf}.id"),
                        "duplicate",
                        "This provider is listed twice.",
                    );
                }
            }
            validate_provider(errors, &pf, p, existing_id, &mut seen_names)
        })
        .collect()
}

/// The issuer URL: fixed for Google, otherwise an `https` URL without a query and
/// without the discovery-document suffix.
pub(crate) fn provider_issuer(
    errors: &mut Errors,
    field: &str,
    provider_type: SsoProviderType,
    issuer: Option<&str>,
) -> String {
    if provider_type == SsoProviderType::Google {
        match issuer.map(str::trim) {
            None | Some("") => GOOGLE_ISSUER.to_owned(),
            Some(s) if s.trim_end_matches('/') == GOOGLE_ISSUER => GOOGLE_ISSUER.to_owned(),
            Some(_) => {
                errors.add(
                    field,
                    "fixed",
                    "Google uses a fixed issuer; leave this empty.",
                );
                GOOGLE_ISSUER.to_owned()
            }
        }
    } else {
        match https_url(errors, field, issuer.unwrap_or("")) {
            Some(u) if u.query().is_some() => {
                errors.add(
                    field,
                    "invalid",
                    "The issuer address must not contain a ? query.",
                );
                String::new()
            }
            Some(u) => {
                let s = u.as_str();
                s.strip_suffix("/.well-known/openid-configuration")
                    .unwrap_or(s)
                    .to_owned()
            }
            None => String::new(),
        }
    }
}

/// Valid, de-duplicated scopes; `openid` is required.
fn provider_scopes(errors: &mut Errors, pf: &str, input: &[String]) -> Vec<String> {
    let mut scopes = Vec::new();
    if input.len() > 20 {
        errors.add(
            format!("{pf}.scopes"),
            "too_many",
            "Request at most 20 scopes.",
        );
    }
    for (j, s) in input.iter().take(20).enumerate() {
        let s = s.trim();
        let ok = !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b == 0x21 || (0x23..=0x5b).contains(&b) || (0x5d..=0x7e).contains(&b));
        if !ok {
            errors.add(
                format!("{pf}.scopes[{j}]"),
                "invalid",
                "Scopes are single words without quotes or backslashes.",
            );
        } else if !scopes.iter().any(|x| x == s) {
            scopes.push(s.to_owned());
        }
    }
    if !scopes.iter().any(|s| s == "openid") {
        errors.add(
            format!("{pf}.scopes"),
            "openid_required",
            "The scopes must include openid.",
        );
    }
    scopes
}

/// The administrators group and the users group of a provider, trimmed; the users
/// group is required while groups decide who gets in.
fn provider_groups(
    errors: &mut Errors,
    pf: &str,
    p: &SsoProviderInput,
) -> (Option<String>, Option<String>) {
    let mut group = |name: Option<&str>, field: &str| {
        name.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| text(errors, &format!("{pf}.{field}"), s, 256))
    };
    let admin_group = group(p.admin_group.as_deref(), "adminGroup");
    let users_group = group(p.users_group.as_deref(), "usersGroup");
    if p.new_people == NewPeoplePolicy::GroupMembers && users_group.is_none() {
        errors.add(
            format!("{pf}.usersGroup"),
            "required",
            "Enter the group's name.",
        );
    }
    (admin_group, users_group)
}

fn validate_provider(
    errors: &mut Errors,
    pf: &str,
    p: &SsoProviderInput,
    existing_id: Option<String>,
    seen_names: &mut BTreeSet<String>,
) -> SsoProvider {
    let button_name = text(errors, &format!("{pf}.buttonName"), &p.button_name, 64);
    if !button_name.is_empty() && !seen_names.insert(button_name.to_lowercase()) {
        errors.add(
            format!("{pf}.buttonName"),
            "duplicate",
            "Each provider needs a different button name.",
        );
    }

    let issuer = provider_issuer(
        errors,
        &format!("{pf}.issuer"),
        p.provider_type,
        p.issuer.as_deref(),
    );

    let client_id = p.client_id.trim().to_owned();
    if client_id.is_empty() {
        errors.add(format!("{pf}.clientId"), "required", "Enter the client id.");
    } else if client_id.len() > 256 || !client_id.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        errors.add(
            format!("{pf}.clientId"),
            "invalid",
            "The client id must be at most 256 visible ASCII characters.",
        );
    }

    let client_secret = match &p.client_secret {
        Some(s) if !s.expose().trim().is_empty() => {
            let v = s.expose().trim();
            if v.chars().count() > 1024 || has_control(v) {
                errors.add(
                    format!("{pf}.clientSecret"),
                    "invalid",
                    "The client secret is too long or contains control characters.",
                );
            }
            Some(SecretString::new(v))
        }
        _ => {
            if existing_id.is_none() {
                errors.add(
                    format!("{pf}.clientSecret"),
                    "required",
                    "Paste the client secret from your provider.",
                );
            }
            None
        }
    };

    let scopes = provider_scopes(errors, pf, &p.scopes);

    let email_claim = p
        .email_claim
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(p.provider_type.default_email_claim())
        .to_owned();
    if email_claim.len() > 64
        || !email_claim
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
    {
        errors.add(
            format!("{pf}.emailClaim"),
            "invalid",
            "Enter a claim name such as email.",
        );
    }

    // For a provider that is there already, only when the setting changes
    // (`api::admin::validate_save`).
    if existing_id.is_none() && p.mail_access == Some(MailAccess::Automatic) {
        require_trusted_addresses(errors, pf, p.mail_addresses_trusted);
    }

    let (admin_group, users_group) = provider_groups(errors, pf, p);

    SsoProvider {
        existing_id,
        provider_type: p.provider_type,
        button_name,
        issuer,
        client_id,
        client_secret,
        scopes,
        email_claim,
        admin_group,
        users_group,
        new_people: p.new_people,
        require_verified_email: p.require_verified_email,
        private_network: p.private_network,
        mail_access: p.mail_access,
        mail_addresses_trusted: p.mail_addresses_trusted,
    }
}

/// An SSO provider as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoProviderView {
    /// Stable provider id; send it back to update this provider.
    pub id: String,
    /// URL-safe name used in the redirect URL. Fixed when the provider is created.
    #[schema(example = "example-sso")]
    pub slug: String,
    /// Path of the redirect URL to register at the provider; prefix it with this
    /// server's origin.
    #[schema(example = "/auth/oidc/example-sso/callback")]
    pub redirect_path: String,
    /// Preset.
    #[serde(rename = "type")]
    pub provider_type: SsoProviderType,
    /// Button name.
    pub button_name: String,
    /// Issuer URL.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Whether a client secret is stored. The secret itself is never returned.
    pub client_secret_set: bool,
    /// Scopes.
    pub scopes: Vec<String>,
    /// Email claim.
    pub email_claim: String,
    /// Administrators group: whoever is in it is an administrator.
    pub admin_group: Option<String>,
    /// Users group: who can sign in when `newPeople` is `group_members`.
    pub users_group: Option<String>,
    /// New people policy.
    pub new_people: NewPeoplePolicy,
    /// Require verified email.
    pub require_verified_email: bool,
    /// The issuer's host may resolve to private addresses.
    pub private_network: bool,
    /// How its people get their mailbox.
    pub mail_access: MailAccess,
}

/// Single Sign-On as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SingleSignOnView {
    /// Whether SSO is on.
    pub enabled: bool,
    /// Providers in button order.
    pub providers: Vec<SsoProviderView>,
    /// Administrators may sign in through single sign-on (default `false`).
    pub allow_administrators: bool,
}

/// All sign-in methods as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInMethodsView {
    /// Local Accounts.
    pub local_accounts: LocalAccountsSettings,
    /// Mailbox Login.
    pub mailbox_login: MailboxLoginSettings,
    /// Single Sign-On.
    pub single_sign_on: SingleSignOnView,
}

/// A URL-safe slug from a button name, as in the setup page: lowercase ASCII letters
/// and digits, other runs replaced by `-`.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_end_matches('-');
    let out: String = out.chars().take(48).collect();
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "provider".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_domains_emails() {
        assert_eq!(
            parse_host(" Mail.Example.COM. ").as_deref(),
            Some("mail.example.com")
        );
        assert_eq!(parse_host("10.0.0.1").as_deref(), Some("10.0.0.1"));
        assert_eq!(parse_host("https://mail.example.com"), None);
        assert_eq!(parse_host("mail.example.com/path"), None);
        assert_eq!(parse_host("-bad.example.com"), None);
        for numeric in [
            "1234",
            "127.1",
            "0x7f000001",
            "0x7f.1",
            "10.0.0.010",
            "0X7F.0.0.1",
        ] {
            assert_eq!(parse_host(numeric), None, "{numeric}");
        }
        assert_eq!(parse_host("::FFFF:10.0.0.1").as_deref(), Some("10.0.0.1"));
        assert_eq!(parse_host("2001:DB8::1").as_deref(), Some("2001:db8::1"));
        assert_eq!(parse_host("mailserver").as_deref(), Some("mailserver"));
        assert_eq!(parse_host("1e100.net").as_deref(), Some("1e100.net"));
        assert_eq!(
            parse_host("0xcafe.example.com").as_deref(),
            Some("0xcafe.example.com")
        );
        assert_eq!(parse_domain("@Example.org").as_deref(), Some("example.org"));
        assert_eq!(parse_domain("localhost"), None);
        assert_eq!(parse_domain("1.2.3.4"), None);
        assert_eq!(
            normalize_email(" Dana@Example.com ").as_deref(),
            Some("dana@example.com")
        );
        assert_eq!(normalize_email("no-at-sign"), None);
        assert_eq!(normalize_email("a b@example.com"), None);
        assert_eq!(normalize_email("a@b@example.com"), None);
        assert_eq!(normalize_email("dana@localhost"), None);
    }

    #[test]
    fn only_ascii_letters_are_folded_in_email_addresses() {
        // The Kelvin sign is not `k`: Unicode lowercasing would make it one.
        assert_eq!(normalize_email("\u{212A}im@example.net"), None);
        assert_eq!(normalize_email("\u{212A}IM@example.net"), None);
        // Other non-ASCII capitals are refused rather than read as another address.
        assert_eq!(normalize_email("\u{dc}nal@example.org"), None);
        assert_eq!(normalize_email("\u{130}pek@example.org"), None);
        // Lowercase non-ASCII local parts are kept as they are (as stored before).
        assert_eq!(
            normalize_email("\u{fc}nal@Example.ORG").as_deref(),
            Some("\u{fc}nal@example.org")
        );
        assert_eq!(
            normalize_email("Stra\u{df}e@example.org").as_deref(),
            Some("stra\u{df}e@example.org")
        );
        assert!(!is_ascii_email("\u{fc}nal@example.org"));
        assert!(is_ascii_email("kim@example.net"));
    }

    #[test]
    fn cloud_metadata_addresses_are_refused_in_settings() {
        for value in ["169.254.169.254", "::ffff:169.254.169.254", "fd00:ec2::254"] {
            let mut e = Errors::default();
            host(&mut e, "mailServer.host", value);
            assert!(!e.is_empty(), "{value}");
        }
        let mut e = Errors::default();
        assert_eq!(host(&mut e, "h", "10.0.0.5"), "10.0.0.5");
        assert!(e.is_empty());
        for value in ["https://169.254.169.254/", "https://[fd00:ec2::254]:8443/x"] {
            let mut e = Errors::default();
            assert!(https_url(&mut e, "issuer", value).is_none(), "{value}");
            assert!(!e.is_empty(), "{value}");
        }
        let mut e = Errors::default();
        assert!(https_url(&mut e, "issuer", "https://10.0.0.7:8443/").is_some());
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Example SSO"), "example-sso");
        assert_eq!(slugify("  ***  "), "provider");
        assert_eq!(slugify("Company Sign-In!"), "company-sign-in");
    }

    #[test]
    fn secret_string_debug_is_redacted() {
        let s: SecretString = serde_json::from_str("\"topsecret\"").unwrap();
        assert_eq!(format!("{s:?}"), "[redacted]");
        assert_eq!(s.expose(), "topsecret");
    }
}
