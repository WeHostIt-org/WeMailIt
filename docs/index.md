# WeMailIt Documentation

WeMailIt is an email client for Windows, Linux and the web, built for Mailcow servers.

> **Early development.** Today a WeMailIt web server can be set up in the browser, and
> people can sign in with WeMailIt accounts; the mail window then shows built-in sample
> data. The desktop app shows the same sample mail window. The mail engine can already sync mail
> from IMAP servers and send mail over SMTP, but the apps do not use it yet, so you
> cannot read or send real mail in WeMailIt yet.

## Pages

- [The Mail Window](mail-window.md): layout, theme and density, keyboard shortcuts.
  Shows sample data until mail sync lands.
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
| Web client in Docker (mail window with sample data, health check) | Available |
| Web server setup wizard, sign-in with local accounts, sign-out, administrator recovery sign-in (see [Sign-In](sign-in.md)) | Available |
| Administrator settings | API only, no pages yet |
| Two-step verification, self-registration | Planned (settings can be saved) |
| Mailbox Login and Single Sign-On | Planned (settings can be saved) |
| Desktop app on Windows (first run, mail window with sample data) | Builds from source |
| Desktop app on Linux | Not yet tested |
| Mail window: folders, threaded list, reading pane, theme, density | Available, sample data only |
| Mail sync from IMAP servers (engine only, see [Mail sync](mail-sync.md)) | In development |
| Reading real mail in the apps | Planned |
| Sending mail over SMTP, with a copy in Sent (engine only, see [Sending mail](sending.md)) | In development |
| Writing and sending mail in the apps | Planned |
| Filters and vacation replies (ManageSieve) | Planned |
| Calendars and contacts (SOGo CalDAV/CardDAV) | Planned |
| Account setup from an email address (Mailcow autoconfig) | Planned |
