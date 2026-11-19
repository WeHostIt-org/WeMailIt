# WeMailIt Documentation

WeMailIt is an email client for Windows, Linux and the web, built for Mailcow servers.

> **Early scaffold.** Today WeMailIt starts and shows its mail window with built-in
> sample data, and reports its engine version. It cannot read or send real mail yet.

## Pages

- [The Mail Window](mail-window.md): layout, theme and density, keyboard shortcuts.
  Shows sample data until mail sync lands.
- [Install](install.md): run the web client with Docker, or build the desktop app.
- [Development](development.md): set up a development environment, run checks,
  update the API contract.

## What Works Today

| Feature | Status |
|---|---|
| Web client in Docker (mail window with sample data, health check) | Available |
| Desktop app on Windows (mail window with sample data) | Builds from source |
| Desktop app on Linux | Not yet tested |
| Mail window: folders, threaded list, reading pane, theme, density | Available, sample data only |
| Reading and sending mail (IMAP, SMTP) | Planned |
| Filters and vacation replies (ManageSieve) | Planned |
| Calendars and contacts (SOGo CalDAV/CardDAV) | Planned |
| Account setup from an email address (Mailcow autoconfig) | Planned |
