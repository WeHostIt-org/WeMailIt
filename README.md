# WeMailIt

WeMailIt is an email client for Windows and Linux desktops and the web, with first-class
support for [Mailcow](https://mailcow.email/) servers.

> **Status: early development.** The main mail window exists and shows built-in sample
> data. The engine can sync mail from IMAP servers into a local store and group it into
> conversations, and send mail over SMTP with a copy in the Sent folder, but the window
> does not use it yet: there is no HTTP API for it. See [docs/](docs/index.md) for what
> you can run today.

## How It Fits Together

One Rust mail engine, used two ways:

```text
                 ┌──────────────────────────┐
                 │  web/  (React UI)        │
                 └───────┬──────────┬───────┘
          Tauri invoke   │          │  HTTP /api/v1
                 ┌───────▼───┐  ┌───▼──────────────────┐
                 │ desktop   │  │ wemailit-server      │  ← Docker image
                 │ (Tauri 2) │  │ (axum)               │
                 └───────┬───┘  └───┬──────────────────┘
                         └────┬─────┘
                     ┌────────▼────────┐
                     │ wemailit-core   │  mail engine (Rust)
                     └─────────────────┘
```

A browser cannot speak IMAP or SMTP, so the web client talks to `wemailit-server`, which
runs the engine. The desktop app embeds the engine directly.

| Path | What it is |
|---|---|
| `crates/wemailit-core` | Engine library: accounts, mail store (SQLite on the desktop, PostgreSQL on the server), IMAP sync, threading, SMTP sending. |
| `crates/wemailit-server` | HTTP server: JSON API under `/api/v1`, first-time setup, sign-in and sessions, serves the web UI. |
| `apps/desktop/src-tauri` | Tauri 2 desktop shell around the same UI and engine. |
| `web/` | Vite + React + TypeScript UI. Design tokens in `web/src/styles/tokens.css`. |
| `api/openapi.json` | API contract generated from the server code. |
| `docs/` | User and developer documentation. |

## Planned

The HTTP API and UI for mail (including a compose window), IMAP IDLE (push),
ManageSieve (filters, vacation replies), calendars and contacts through Mailcow's SOGo
(CalDAV/CardDAV), and Mailcow autoconfig. Later: Mailcow-specific extras.

## Documentation

- [Documentation index](docs/index.md)
- [Install](docs/install.md)
- [First-Time Setup](docs/first-time-setup.md) and [Sign-In](docs/sign-in.md) (web server)
- [Development](docs/development.md)
