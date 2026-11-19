//! IMAP client.
//!
//! - [`conn`]: wire framing (responses with literals, tagged commands, literals in
//!   commands). Responses are parsed with `imap-proto`.
//! - [`session`]: connect over implicit TLS or STARTTLS, capabilities, login, `LIST`
//!   with SPECIAL-USE, `SELECT` with CONDSTORE, `ENABLE QRESYNC`, `UID SEARCH`,
//!   `UID FETCH`.
//! - [`tls`]: rustls configuration with the platform certificate verifier.
//! - [`utf7`]: modified UTF-7 mailbox names.
//!
//! The folder synchronisation algorithm built on top lives in [`crate::sync`].

pub(crate) mod conn;
pub(crate) mod session;
pub(crate) mod tls;
pub(crate) mod utf7;

#[cfg(test)]
pub(crate) mod fake;
