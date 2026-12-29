# WeMailIt

> [!WARNING]
> **AI Disclaimer**
>
> **AI is heavily used in this project.** WeMailIt is built primarily with **Claude Code**, with minor usage of **ChatGPT Codex** and **Google Gemini**.

WeMailIt is an email client for Windows and Linux desktops and the web, with first-class
support for [Mailcow](https://mailcow.email/) servers.

> **Status: early development.** The web client (through `wemailit-server`) and the
> desktop app read, search, sync, write and send real mail, with drafts, filters,
> vacation replies, contacts and calendars on the mail server; the web server also has
> administration pages for people, linked desktop apps and Mailcow. Nothing has been
> tried against a real Mailcow server yet. See
> [What Works Today](docs/index.md#what-works-today).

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
| `web/` | Vite + React + TypeScript UI. Design tokens in `web/src/styles/tokens.css`, the theme in `web/src/styles/themes/`. |
| `api/openapi.json` | API contract generated from the server code. |
| `docs/` | User and developer documentation. |

## Planned

Account setup from an email address (Mailcow autoconfig), offline mail and new-mail
notifications for the installed web app, passkeys, self-registration, searching on the
mail server, the contacts directory, exporting calendars, and a tested Linux desktop
app. The full list is in [What Works Today](docs/index.md#what-works-today).

## Documentation

- [Documentation index](docs/index.md)
- [Install](docs/install.md)
- [First-Time Setup](docs/first-time-setup.md) and [Sign-In](docs/sign-in.md) (web server)
- [Development](docs/development.md)

## Licence

[AGPL-3.0-only](LICENSE).
