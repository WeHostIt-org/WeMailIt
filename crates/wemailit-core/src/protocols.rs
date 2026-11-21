//! Protocol support plan.
//!
//! IMAP synchronisation lives in the (private) `imap` and `sync` modules, SMTP
//! submission in the (private) `smtp` module and message composition in
//! [`crate::compose`]; all are used through [`crate::Engine`]. The other protocols
//! are not implemented yet; each will become its own module when work on it starts.
//! They are listed here so the intended shape of the engine is visible in the API
//! docs.
//!
//! | Protocol | Purpose | Status |
//! |---|---|---|
//! | IMAP4rev1 (TLS/STARTTLS, SPECIAL-USE, CONDSTORE/QRESYNC) | Reading and syncing mail | Implemented (sync, on-demand bodies, `APPEND` to Sent) |
//! | SMTP submission (TLS/STARTTLS, `AUTH PLAIN`/`LOGIN`, `SIZE`, `8BITMIME`, `SMTPUTF8`) | Sending mail | Implemented (engine API `send_message`) |
//! | IMAP IDLE | Push notification of new mail | Planned |
//! | IMAP changes (flags, move, delete) | Acting on mail | Planned |
//! | Drafts on the server, outbox and retry queue | Composing over time, sending offline | Planned |
//! | `ManageSieve` | Server-side filters and vacation replies | Planned |
//! | `CalDAV` / `CardDAV` via `SOGo` | Calendars and contacts on Mailcow | Planned |
//! | Mailcow autoconfig / autodiscover | Account setup from an email address | Planned |
//!
//! Later: Mailcow-specific extras (for example temporary aliases and spam settings)
//! through the Mailcow API.
