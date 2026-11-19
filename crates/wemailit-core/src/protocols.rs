//! Protocol support plan.
//!
//! IMAP synchronisation lives in the (private) `imap` and `sync` modules and is used
//! through [`crate::Engine`]. The other protocols are not implemented yet; each will
//! become its own module when work on it starts. They are listed here so the intended
//! shape of the engine is visible in the API docs.
//!
//! | Protocol | Purpose | Status |
//! |---|---|---|
//! | IMAP4rev1 (TLS/STARTTLS, SPECIAL-USE, CONDSTORE/QRESYNC) | Reading and syncing mail | Implemented (read-only sync, on-demand bodies) |
//! | IMAP IDLE | Push notification of new mail | Planned |
//! | IMAP changes (flags, move, delete) | Acting on mail | Planned |
//! | SMTP submission | Sending mail | Planned |
//! | `ManageSieve` | Server-side filters and vacation replies | Planned |
//! | `CalDAV` / `CardDAV` via `SOGo` | Calendars and contacts on Mailcow | Planned |
//! | Mailcow autoconfig / autodiscover | Account setup from an email address | Planned |
//!
//! Later: Mailcow-specific extras (for example temporary aliases and spam settings)
//! through the Mailcow API.
