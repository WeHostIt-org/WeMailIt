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
}

impl AccountConfig {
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
        }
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
    fn mailcow_preset_uses_standard_ports() {
        let cfg = sample();
        assert_eq!(cfg.imap.port, 993);
        assert_eq!(cfg.imap.security, TransportSecurity::Tls);
        assert_eq!(cfg.smtp.port, 587);
        assert_eq!(cfg.smtp.security, TransportSecurity::StartTls);
        assert!(cfg.validate().is_ok());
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
