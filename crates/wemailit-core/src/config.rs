//! Account configuration model.
//!
//! These types describe *how to reach* a mail account. They contain no credentials:
//! secrets will be stored separately (OS keychain on desktop, encrypted store on the
//! server) once authentication is implemented.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// How the connection to a server is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportSecurity {
    /// TLS from the first byte (IMAPS 993, SMTPS 465).
    Tls,
    /// Plain connection upgraded with STARTTLS (IMAP 143, Submission 587).
    StartTls,
    /// No transport security. Only intended for local testing.
    None,
}

/// A host/port pair plus its transport security.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEndpoint {
    /// DNS name or IP address of the server.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Transport security to use.
    pub security: TransportSecurity,
}

impl ServerEndpoint {
    /// Creates an endpoint.
    pub fn new(host: impl Into<String>, port: u16, security: TransportSecurity) -> Self {
        Self {
            host: host.into(),
            port,
            security,
        }
    }

    /// A stable text form of the endpoint for comparing and storing which server
    /// something belongs to: `<security>://<host>:<port>`, with the host lower case
    /// and without surrounding spaces or a trailing dot (`tls://mail.example.org:993`).
    /// Two endpoints with the same fingerprint are the same server.
    pub fn fingerprint(&self) -> String {
        let security = match self.security {
            TransportSecurity::Tls => "tls",
            TransportSecurity::StartTls => "starttls",
            TransportSecurity::None => "none",
        };
        let host = self.host.trim().trim_end_matches('.').to_ascii_lowercase();
        format!("{security}://{host}:{}", self.port)
    }

    fn validate(&self, host_field: &'static str, port_field: &'static str) -> Result<()> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err(Error::invalid_config(host_field, "must not be empty"));
        }
        if host.chars().any(char::is_whitespace) {
            return Err(Error::invalid_config(
                host_field,
                "must not contain whitespace",
            ));
        }
        if rustls::pki_types::ServerName::try_from(host.to_owned()).is_err() {
            return Err(Error::invalid_config(
                host_field,
                "must be a valid host name or IP address",
            ));
        }
        if self.port == 0 {
            return Err(Error::invalid_config(port_field, "must not be 0"));
        }
        Ok(())
    }
}

/// Connection settings for one mail account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    /// Name shown in the UI and used as the default sender name.
    pub display_name: String,
    /// The account's primary email address.
    pub email: String,
    /// Login name for the servers, if it is not the email address (Mailcow logs in
    /// with the email address, so this is usually `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Incoming mail server (IMAP).
    pub imap: ServerEndpoint,
    /// Outgoing mail server (SMTP submission).
    pub smtp: ServerEndpoint,
    /// The filter service (ManageSieve), when it is not on the IMAP host's
    /// port 4190 (Server Settings, "Filters (ManageSieve)"). `None`, the
    /// default and what older settings read as: the IMAP host on 4190. Always
    /// STARTTLS, with the certificate checked, like every other server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<FilterServer>,
    /// The account was set up for a Mailcow server: made by
    /// [`AccountConfig::mailcow`] (on the desktop, Detect Settings without
    /// servers typed in; on a WeMailIt server, Mailbox Login on a Mail Server
    /// of kind Mailcow). Such a server adds its own `Authentication-Results`
    /// on top of every message it accepts, which Always Load From This Sender
    /// relies on ([`crate::pictures`]). Cleared when the account's servers are
    /// changed to another host or away from the Mailcow layout. Older settings
    /// read as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub made_for_mailcow: bool,
}

/// Where an account's filter service (ManageSieve) is, when it is not on the
/// IMAP host's port 4190 ([`AccountConfig::filters`]). Connected to with
/// STARTTLS only. The saved mail password is sent there, so a custom host or
/// port passes the same connect policy as a mail server the person enters
/// (see [`crate::net::ConnectPolicy`]): on a server engine, only where the
/// administrator allows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterServer {
    /// DNS name or IP address.
    pub host: String,
    /// TCP port (4190 is ManageSieve's own).
    pub port: u16,
}

impl FilterServer {
    /// Creates a filter server setting.
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    /// Checks that the setting is structurally valid (as a server endpoint's
    /// host and port: `filters.host`, `filters.port`).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] naming the field.
    pub fn validate(&self) -> Result<()> {
        ServerEndpoint::new(self.host.clone(), self.port, TransportSecurity::StartTls)
            .validate("filters.host", "filters.port")
    }

    /// Whether this is just the default for an account whose IMAP host is
    /// `imap_host`: that host (ignoring case and a trailing dot) on 4190.
    pub fn is_default_for(&self, imap_host: &str) -> bool {
        self.port == crate::managesieve::DEFAULT_PORT
            && crate::engine::same_host(&self.host, imap_host)
    }
}

impl AccountConfig {
    /// The filter service's host and port: [`AccountConfig::filters`], else
    /// the IMAP host on 4190. The second value says whether it was set.
    pub fn filter_server(&self) -> (FilterServer, bool) {
        match &self.filters {
            Some(f) if !f.is_default_for(&self.imap.host) => {
                (FilterServer::new(f.host.trim(), f.port), true)
            }
            _ => (
                FilterServer::new(self.imap.host.trim(), crate::managesieve::DEFAULT_PORT),
                false,
            ),
        }
    }
    /// Settings for a Mailcow server using its standard ports
    /// (IMAPS 993, SMTP submission with STARTTLS on 587).
    pub fn mailcow(
        display_name: impl Into<String>,
        email: impl Into<String>,
        host: impl Into<String>,
    ) -> Self {
        let host = host.into();
        Self {
            display_name: display_name.into(),
            email: email.into(),
            username: None,
            imap: ServerEndpoint::new(host.clone(), 993, TransportSecurity::Tls),
            smtp: ServerEndpoint::new(host, 587, TransportSecurity::StartTls),
            filters: None,
            made_for_mailcow: true,
        }
    }

    /// Whether the IMAP and SMTP servers are the Mailcow layout of the IMAP
    /// host (993 with TLS, 587 with STARTTLS).
    pub fn has_mailcow_layout(&self) -> bool {
        let layout = Self::mailcow("", "", self.imap.host.clone());
        self.imap == layout.imap && self.smtp == layout.smtp
    }

    /// Checks that the settings are structurally valid.
    ///
    /// This does not contact any server.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidConfig`] naming the first invalid field.
    pub fn validate(&self) -> Result<()> {
        if self.display_name.trim().is_empty() {
            return Err(Error::invalid_config("display_name", "must not be empty"));
        }
        validate_email(&self.email)?;
        if let Some(user) = &self.username {
            if user.trim().is_empty() {
                return Err(Error::invalid_config(
                    "username",
                    "must not be empty if set",
                ));
            }
        }
        self.imap.validate("imap.host", "imap.port")?;
        self.smtp.validate("smtp.host", "smtp.port")?;
        if let Some(filters) = &self.filters {
            filters.validate()?;
        }
        Ok(())
    }

    /// The login name: [`AccountConfig::username`], else the email address.
    pub fn login_name(&self) -> &str {
        self.username.as_deref().unwrap_or(&self.email)
    }
}

/// Minimal structural check: exactly one `@`, non-empty local part and domain,
/// no whitespace. Full RFC 5322 validation is deliberately out of scope.
fn validate_email(email: &str) -> Result<()> {
    let mut parts = email.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Error::invalid_config(
            "email",
            "must contain exactly one '@'",
        ));
    };
    if local.is_empty() || domain.is_empty() {
        return Err(Error::invalid_config(
            "email",
            "local part and domain must not be empty",
        ));
    }
    if email.chars().any(char::is_whitespace) {
        return Err(Error::invalid_config(
            "email",
            "must not contain whitespace",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AccountConfig {
        AccountConfig::mailcow("Ada Lovelace", "ada@example.org", "mail.example.org")
    }

    #[test]
    fn the_filter_server_setting_is_optional_and_checked() {
        // Settings stored before the setting existed still read, as the
        // default, and are written back without it.
        let mut json = serde_json::to_value(sample()).unwrap();
        assert!(json.get("filters").is_none());
        json.as_object_mut().unwrap().remove("filters");
        let old: AccountConfig = serde_json::from_value(json).unwrap();
        assert_eq!(old.filters, None);
        let (server, custom) = old.filter_server();
        assert_eq!(server, FilterServer::new("mail.example.org", 4190));
        assert!(!custom);

        // The IMAP host on 4190 (any case, trailing dot) is the default.
        let mut cfg = sample();
        cfg.filters = Some(FilterServer::new("Mail.Example.org.", 4190));
        assert!(!cfg.filter_server().1);
        cfg.filters = Some(FilterServer::new("sieve.example.org", 4190));
        assert_eq!(
            cfg.filter_server(),
            (FilterServer::new("sieve.example.org", 4190), true)
        );
        cfg.filters = Some(FilterServer::new("mail.example.org", 2000));
        assert!(cfg.filter_server().1);
        assert!(cfg.validate().is_ok());

        // Checked as a server endpoint's host and port.
        for (host, port) in [("", 4190), ("mail.example.org", 0), ("bad host", 4190)] {
            cfg.filters = Some(FilterServer::new(host, port));
            assert!(cfg.validate().is_err(), "{host}:{port}");
        }
    }

    #[test]
    fn mailcow_preset_uses_standard_ports() {
        let cfg = sample();
        assert_eq!(cfg.imap.port, 993);
        assert_eq!(cfg.imap.security, TransportSecurity::Tls);
        assert_eq!(cfg.smtp.port, 587);
        assert_eq!(cfg.smtp.security, TransportSecurity::StartTls);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn the_mailcow_mark_is_set_by_the_preset_and_old_settings_read_without_it() {
        let cfg = sample();
        assert!(cfg.made_for_mailcow && cfg.has_mailcow_layout());
        let json = serde_json::to_value(&cfg).unwrap();
        assert_eq!(json["made_for_mailcow"], true);
        let mut old = json;
        old.as_object_mut().unwrap().remove("made_for_mailcow");
        let old: AccountConfig = serde_json::from_value(old).unwrap();
        assert!(!old.made_for_mailcow);
        // Written back without the field when it is not set.
        assert!(serde_json::to_value(&old)
            .unwrap()
            .get("made_for_mailcow")
            .is_none());
        let mut moved = sample();
        moved.imap.port = 143;
        assert!(!moved.has_mailcow_layout());
    }

    #[test]
    fn rejects_bad_email() {
        for bad in [
            "",
            "ada",
            "@example.org",
            "ada@",
            "a@b@c",
            "ada @example.org",
        ] {
            let mut cfg = sample();
            cfg.email = bad.to_owned();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(Error::InvalidConfig { field: "email", .. })
                ),
                "accepted {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_zero_port_and_empty_host() {
        let mut cfg = sample();
        cfg.smtp.port = 0;
        assert!(matches!(
            cfg.validate(),
            Err(Error::InvalidConfig {
                field: "smtp.port",
                ..
            })
        ));

        let mut cfg = sample();
        cfg.imap.host = "  ".to_owned();
        assert!(matches!(
            cfg.validate(),
            Err(Error::InvalidConfig {
                field: "imap.host",
                ..
            })
        ));
    }

    #[test]
    fn fingerprints_ignore_case_and_trailing_dots_but_not_port_or_security() {
        let a = ServerEndpoint::new(" Mail.Example.org. ", 993, TransportSecurity::Tls);
        assert_eq!(a.fingerprint(), "tls://mail.example.org:993");
        let b = ServerEndpoint::new("mail.example.org", 143, TransportSecurity::StartTls);
        assert_eq!(b.fingerprint(), "starttls://mail.example.org:143");
        let c = ServerEndpoint::new("mail.example.org", 993, TransportSecurity::StartTls);
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    #[test]
    fn serializes_security_as_snake_case() {
        let json = serde_json::to_value(sample()).unwrap();
        assert_eq!(json["smtp"]["security"], "start_tls");
        let back: AccountConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, sample());
    }
}
