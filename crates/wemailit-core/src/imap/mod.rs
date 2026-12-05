//! IMAP client.
//!
//! - [`conn`]: wire framing (responses with literals, tagged commands, literals in
//!   commands). Responses are parsed with `imap-proto`.
//! - [`session`]: connect over implicit TLS or STARTTLS, capabilities, login, `LIST`
//!   with SPECIAL-USE, `SELECT` with CONDSTORE, `ENABLE QRESYNC`, `UID SEARCH`,
//!   `UID FETCH`.
//! - [`search`]: searching a mailbox on the server (the typed program and the
//!   bounded reading of the answer).
//! - TLS configuration lives in [`crate::tls`] (shared with SMTP).
//! - [`utf7`]: modified UTF-7 mailbox names.
//!
//! The folder synchronisation algorithm built on top lives in [`crate::sync`].

pub(crate) mod conn;
pub(crate) mod search;
pub(crate) mod session;
pub(crate) mod utf7;

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    allow(dead_code, clippy::unwrap_used, clippy::missing_panics_doc)
)]
pub(crate) mod fake;
