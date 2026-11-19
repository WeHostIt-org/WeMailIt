//! Planned protocol support. **Nothing in this module is implemented yet.**
//!
//! Each item below will become its own submodule when work on it starts. They are
//! listed here so the intended shape of the engine is visible in the API docs.
//!
//! | Protocol | Purpose | Status |
//! |---|---|---|
//! | IMAP4rev1 / IMAP4rev2 (+ IDLE, CONDSTORE/QRESYNC) | Reading and syncing mail | Planned |
//! | SMTP submission | Sending mail | Planned |
//! | `ManageSieve` | Server-side filters and vacation replies | Planned |
//! | `CalDAV` / `CardDAV` via `SOGo` | Calendars and contacts on Mailcow | Planned |
//! | Mailcow autoconfig / autodiscover | Account setup from an email address | Planned |
//!
//! Later: Mailcow-specific extras (for example temporary aliases and spam settings)
//! through the Mailcow API.
