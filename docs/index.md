# WeMailIt Documentation

WeMailIt is an email client for Windows, Linux and the web, built for Mailcow servers.

> **Early development.** Today a WeMailIt web server can be set up in the browser.
> People sign in with a WeMailIt account or with their mail account (Mailbox Login); the
> web client then shows **their own mail, read-only**, synced by the server when they
> press Sync. Writing and sending mail is not available in the apps yet. The desktop app
> still shows built-in sample mail.

## Pages

- [The Mail Window](mail-window.md): layout, reading your mail, Sync, theme and
  density, keyboard shortcuts.
- [Install](install.md): run the web client with Docker, or build the desktop app.
- [First Time Setup](first-time-setup.md): the setup code, the web setup wizard for a new
  server, and the desktop app's first run.
- [Signing In](signing-in.md): the web client's sign-in page, signing out, and the
  administrator recovery page.
- [Sign-In Administration](sign-in.md): sign-in methods, sessions, the administrator
  recovery sign-in, the master key, and backing up the server data.
- [Mail sync](mail-sync.md): what the mail engine's IMAP sync supports today, and what
  it does not.
- [Sending mail](sending.md): what the mail engine supports when sending (SMTP,
  attachments, Bcc, the Sent folder), and what it does not.
- [Development](development.md): set up a development environment, run checks,
  update the API contract.

## What Works Today

| Feature | Status |
|---|---|
| Web client in Docker (mail window, health check) | Available |
| Web server setup wizard, sign-in with local accounts, sign-out, administrator recovery sign-in (see [Sign-In](sign-in.md)) | Available |
| Mailbox Login: sign in with your mail account, mailbox added automatically (see [Sign-In](sign-in.md#mailbox-login)) | Available |
| Administrator settings | API only, no pages yet |
| Two-step verification, self-registration | Planned (settings can be saved) |
| Single Sign-On | Planned (settings can be saved) |
| Desktop app on Windows (first run, mail window with sample data) | Builds from source |
| Desktop app on Linux | Not yet tested |
| Mail window: folders, threaded list, reading pane, theme, density | Available |
| Reading your own mail in the web client (read-only, plain text, manual Sync; see [The Mail Window](mail-window.md)) | Available |
| Mail sync from IMAP servers (see [Mail sync](mail-sync.md)) | Available in the web server; desktop app planned |
| Reading real mail in the desktop app | Planned |
| Sending mail over SMTP, with a copy in Sent (engine only, see [Sending mail](sending.md)) | In development |
| Writing and sending mail in the apps | Planned |
| Filters and vacation replies (ManageSieve) | Planned |
| Calendars and contacts (SOGo CalDAV/CardDAV) | Planned |
| Account setup from an email address (Mailcow autoconfig) | Planned |
