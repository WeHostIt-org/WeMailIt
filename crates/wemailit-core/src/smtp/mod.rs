//! SMTP submission client (RFC 6409).
//!
//! - [`client`]: connect over implicit TLS (465) or STARTTLS (587), `EHLO`
//!   extensions, `AUTH PLAIN` / `AUTH LOGIN`, and one mail transaction (`MAIL FROM`,
//!   `RCPT TO` per recipient, `DATA` with dot-stuffing) with per-recipient results.
//!   `SIZE`, `8BITMIME` and `SMTPUTF8` are honoured.
//!
//! The same TLS rules as for IMAP apply (see [`crate::tls`]): the certificate is
//! always verified, a STARTTLS endpoint that does not offer or refuses STARTTLS is
//! refused before credentials are sent, data buffered ahead of the TLS handshake is
//! rejected, and credentials are never sent without TLS.
//!
//! The client is small and built on the engine's own TLS layer rather than an SMTP
//! crate, so it shares the TLS configuration with IMAP (and its test hooks) and can
//! report each refused recipient.

pub(crate) mod client;

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(dead_code, clippy::unwrap_used, clippy::missing_panics_doc)
)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
