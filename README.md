# WeMailIt

WeMailIt is an email client for Windows and Linux desktops and the web, with first-class
support for [Mailcow](https://mailcow.email/) servers.

> **Status: early scaffold.** The project structure, build tooling and the main mail
> window exist; the window shows built-in sample data. No mail features work yet: IMAP
> and SMTP are still to be built. See [docs/](docs/index.md) for what you can run today.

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
| `crates/wemailit-core` | Engine library: account model, errors, engine handle. Protocols are planned. |
| `crates/wemailit-server` | HTTP server: JSON API under `/api/v1`, serves the web UI. |
| `apps/desktop/src-tauri` | Tauri 2 desktop shell around the same UI and engine. |
| `web/` | Vite + React + TypeScript UI. Design tokens in `web/src/styles/tokens.css`. |
| `api/openapi.json` | API contract generated from the server code. |
| `docs/` | User and developer documentation. |

## Planned

IMAP, SMTP, ManageSieve (filters, vacation replies), calendars and contacts through
Mailcow's SOGo (CalDAV/CardDAV), and Mailcow autoconfig. Later: Mailcow-specific extras.

## Documentation

- [Documentation index](docs/index.md)
- [Install](docs/install.md)
- [Development](docs/development.md)
