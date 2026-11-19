# Development

## Requirements

- Rust (stable). `rust-toolchain.toml` selects the channel and installs `rustfmt` and
  `clippy` automatically through rustup.
- Node.js 24 and pnpm 10 (`corepack enable` picks the version from `web/package.json`).
- Desktop app only:
  - Windows: Microsoft Edge WebView2 (preinstalled on Windows 10/11).
  - Linux: WebKitGTK 4.1 and friends. On Debian/Ubuntu:
    `sudo apt install libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev build-essential`
- Docker, only to build the container image.

## Repository Layout

| Path | What it is |
|---|---|
| `Cargo.toml` | Cargo workspace: shared dependency versions and lints |
| `crates/wemailit-core` | Engine library |
| `crates/wemailit-server` | HTTP server binary (axum) |
| `apps/desktop/src-tauri` | Tauri 2 desktop shell |
| `web/` | React UI (Vite, TypeScript strict, ESLint, Prettier, Vitest) |
| `api/openapi.json` | Generated API contract (do not edit by hand) |
| `scripts/` | Helper scripts |
| `Dockerfile`, `compose.yaml` | Web client container |

## Web UI and Server

Build the UI once, then run the server, which serves it:

```sh
cd web
pnpm install
pnpm build
cd ..
cargo run -p wemailit-server
# open http://127.0.0.1:8080
```

For UI work with hot reload, run the server and the Vite dev server side by side.
Vite proxies `/api` to `http://127.0.0.1:8080` (override with `WEMAILIT_API_URL`):

```sh
cargo run -p wemailit-server      # terminal 1
cd web && pnpm dev                # terminal 2, open http://localhost:5173
```

Server settings come from environment variables:

| Variable | Default | Meaning |
|---|---|---|
| `WEMAILIT_BIND` | `127.0.0.1:8080` | Listen address |
| `WEMAILIT_WEB_DIR` | `web/dist` | Built web UI directory (relative to the working directory) |
| `WEMAILIT_LOG` | `info` | Log filter (`tracing` `EnvFilter` syntax) |
| `WEMAILIT_LOG_FORMAT` | `text` | `text` or `json` |

Other server flags: `--print-openapi`, `--healthcheck`, `--version`, `--help`.

### Web UI Structure

The UI is the main mail window from the approved mockup
(`design/mockups/main-window.html`), built as React components with plain CSS.

| Path in `web/src` | What it is |
|---|---|
| `main.tsx`, `App.tsx` | Entry point; applies saved preferences, provides the mail source, loads the engine version |
| `App.css` | Shell styles: rail, top bar, status bar, theme menu, module placeholders |
| `shell/` | `AppShell` (layout, Ctrl+1…5 and Ctrl+K), `ModuleRail`, `TopBar`, `ThemeMenu`, `SyncChip`, `StatusBar`, `ModuleEmptyState` ("Not Available Yet" pages and the Settings engine status) |
| `mail/model.ts` | Domain types: `Account`, `Folder`, `Tag`, `Conversation`, `Message`, `Attachment`, `Contact`, `AgendaItem`, `MailboxOverview`, `SourceStatus`, `MailboxView` |
| `mail/source.ts` | The `MailSource` interface: everything the mail view reads |
| `mail/sampleSource.ts`, `mail/sampleData.ts` | `SampleMailSource`: the built-in fictional mailbox from the mockup |
| `mail/mailSourceContext.ts` | React context and `useMailSource()` hook |
| `mail/MailView.tsx` | Mail workspace state: current folder, filter, sort, open conversation, sidebar |
| `mail/FolderPane.tsx`, `MessageList.tsx`, `ReadingPane.tsx`, `ContactSidebar.tsx` | The four panes |
| `mail/format.ts` | Date groups, times, sizes, initials, plain-text body blocks |
| `mail/mail.css` | Styles for the four panes |
| `preferences/` | Theme and density: load and save (localStorage, wrapped in try/catch), apply as `data-theme` / `data-density` on `<html>` |
| `ui/` | `Icon`, `Avatar`, `useAsync`, and the inert-control helpers (`InertButton`, `inertProps`, `InertTooltip`) |
| `styles/tokens.css`, `styles/global.css` | Design tokens and base styles |

**Data.** Components never import the sample data. They call `useMailSource()` and use
the `MailSource` interface (`getOverview`, `listConversations`, `getMessages`,
`getContact`, `getAgenda`, `getRecentConversations`, `now`). To connect real mail,
implement `MailSource` on top of the engine (Tauri `invoke` on the desktop, `/api/v1` in
the browser) and pass it to `App` instead of `SampleMailSource`. While the source's
`kind` is `"sample"` and its status `state` is `"sample"`, the UI labels everything as
sample data.

**Unbuilt features.** Controls for features that do not exist yet use `InertButton` or
`inertProps(label)`: they stay focusable, carry `aria-disabled="true"` and an
`aria-describedby` pointing at a hidden "Not Available Yet" text, do nothing when
pressed, and show a shared "Not Available Yet" tooltip on hover and focus. Do not wire a
control to fake behaviour; make it inert until the feature exists.

**CSP.** The desktop app's Content Security Policy is `style-src 'self'` with no
`unsafe-inline`. Do not add `<style>` blocks, `style="…"` attributes in HTML, or inline
scripts. The only runtime styles are two genuinely dynamic values set through the CSSOM
(the storage meter width and the tooltip position), which the policy allows.

User documentation for the window is in [mail-window.md](mail-window.md); update it
when the window changes.

### Design Tokens

All colours, spacing, type and radii live in `web/src/styles/tokens.css` as CSS custom
properties, with light and dark themes and the Compact density overrides. Components use
only `var(--…)` values. The token names and values are the mockup's, except that account,
tag and file-badge colours are named by slot or hue (`--color-account-1`,
`--tag-cyan-bg`) rather than by the sample content (`work`, `harbor`).

The visual theme follows the design tokens of WeManageIt, our sibling product: its
"Graphite" theme (WeManageIt's `DESIGN.md`, with the values in `web/src/graphite.css`,
`evolution.css` and `reading.css` of that repository). WeMailIt copies the Graphite
light and dark values: graphite surfaces, Signal Cyan for selection, focus, links and
the one primary action, magenta only as a brand note, and flat depth with no shadows.
The approved main window mockup, `design/mockups/main-window.html`, uses the same
values and marks the few it derives (tag, avatar and account colours). When
WeManageIt's palette changes, update both files.

## Desktop App

The desktop app embeds the engine and loads the same UI. Its `engine_info` command is
what the UI calls when it detects Tauri.

```sh
cd web && pnpm install && pnpm build && cd ..   # the shell bundles web/dist
cargo run -p wemailit-desktop
```

`cargo build` of the desktop crate fails if `web/dist` does not exist, because Tauri
embeds the UI at compile time.

With the Tauri CLI (`cargo install tauri-cli --version "^2"`) you also get hot reload
and installers:

```sh
cd apps/desktop/src-tauri
cargo tauri dev     # runs `pnpm dev` in web/ and opens the app
cargo tauri build   # NSIS on Windows; .deb and AppImage on Linux
```

The icons in `apps/desktop/src-tauri/icons` are generated placeholders
(`node scripts/gen-placeholder-icons.mjs`); replace them with real artwork.

**Windows GNU toolchain note.** On `x86_64-pc-windows-gnu` the desktop crate is built as
an `rlib` only (no `cdylib`), because the MinGW linker cannot export that many symbols.
The linker also prints a harmless `.rsrc merge failure: multiple non-default manifests`
warning.

## Checks

These are the same checks CI runs.

```sh
# Rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Web
cd web
pnpm lint
pnpm format:check
pnpm typecheck
pnpm test
pnpm build
```

`cargo clippy`/`cargo test --workspace` include the desktop crate, so build `web/dist`
first. CI checks the desktop crate in a separate Linux job (`desktop:linux`) and
excludes it from the other Rust jobs. Without `web/dist`, add
`--exclude wemailit-desktop` to both commands.

## Mail Engine

`crates/wemailit-core` is the engine. Front-ends only use the `Engine` handle; every
mail operation is `async` and returns plain `Serialize` types from `model.rs`.

| Module | What it does |
|---|---|
| `engine.rs` | `Engine` handle: accounts, folders, sync, conversations, bodies. Runs SQLite work on Tokio's blocking pool. |
| `config.rs` | `AccountConfig`: how to reach the servers (no credentials). |
| `model.rs` | Returned data: `Folder`, `ConversationSummary`, `MessageSummary`, `MessageBody`, sync reports … |
| `secret.rs` | `Secret` (zeroized on drop, `[redacted]` in `Debug`/`Display`), `SecretStore` trait, `MemorySecretStore`. |
| `store/` | SQLite store (bundled SQLite via `rusqlite`). All SQL lives here. `migrations.rs` holds versioned migrations (`PRAGMA user_version`). |
| `imap/conn.rs` | IMAP framing: responses with literals, tagged commands, literals in commands. Parsing by `imap-proto`. |
| `imap/session.rs` | Connect (TLS / STARTTLS), capabilities, login, `LIST` + SPECIAL-USE, `SELECT`/`EXAMINE` + CONDSTORE, `ENABLE QRESYNC`, `UID SEARCH`, `UID FETCH`. |
| `imap/tls.rs` | rustls (`ring`) with `rustls-platform-verifier` (OS trust store). |
| `sync.rs` | Folder sync algorithm (QRESYNC → CONDSTORE → full-flag fallback; UIDVALIDITY reset; expunge detection). The module docs describe each step. |
| `thread.rs` | Threading rules: References/In-Reply-To with matching subject, subject fallback with shared participant, Junk/Trash scopes, reference caps. |
| `mime.rs` | Bodies, attachments, charsets, snippets and RFC 2047 headers via `mail-parser`. |
| `imap/fake.rs`, `tests.rs` | Test-only fake IMAP server and engine tests against it. |
| `live_tests.rs` | Tests against a real server (skipped unless configured, see below). |

Engine API (all `async` except construction):

- `Engine::new()` (ephemeral: in-memory store and secrets) or
  `Engine::open(EngineOptions { store, secrets })` (SQLite file + a `SecretStore`).
- `add_account(config, password)` (logs in to verify, stores account and folder list),
  `accounts()`, `set_password(..)`, `remove_account(..)` (local data only).
- `list_folders(account)`, `sync_account(account)`, `sync_folder(folder)`.
- `list_conversations(folder, Paging)`, `conversation(id)`, `message(id)`,
  `fetch_body(message)`.

Security rules the engine follows, and reviews should check:

- Passwords are `Secret`s. They never go into SQLite, logs, error messages or `Debug`
  output (tests assert this). IMAP commands are traced by name only, and command
  buffers are zeroized.
- TLS always verifies the certificate and host name against the OS trust store. There
  is no option to skip verification. STARTTLS is mandatory when configured; a server
  without it is refused before credentials are sent, and data the server sends ahead of
  the TLS handshake is rejected.
- `TransportSecurity::None` (plain TCP) is refused. Only test builds (`#[cfg(test)]`)
  can enable it, for the fake server and local test servers.
- `MessageBody::html` is the sender's HTML, **unsanitised**. The UI must sanitise it
  and block remote content.
- Everything an IMAP server sends is untrusted (one engine serves many users in the
  server). Responses are bounded by the limits below; anything that cannot be parsed
  fails the command rather than being skipped, and sync state only advances on
  complete results.
- Threading never mixes Junk, Trash and other folders (`thread::ThreadScope`), and
  list views only aggregate messages of the listed folder's scope.

### Resource Limits

| Limit | Value | Defined in |
|---|---|---|
| Longest response line; largest response except a full body | 16 MiB (`MAX_LINE`) | `imap/conn.rs` |
| Largest literal except in a full body fetch | 1 MiB (`MAX_LITERAL`) | `imap/conn.rs` |
| Largest full body (`BODY.PEEK[]`) response | 256 MiB (`MAX_RESPONSE`) | `imap/conn.rs` |
| Bytes / responses per command | 64 MiB (+256 MiB for a body fetch) / 500 000 (`MAX_COMMAND_BYTES`, `MAX_COMMAND_RESPONSES`) | `imap/conn.rs` |
| Parenthesis nesting parsed (`imap-proto` recurses per level) | 64 in release, 24 in debug builds (`MAX_NESTING`) | `imap/conn.rs` |
| Idle read timeout | 60 s (`Connector`) | `imap/session.rs` |
| Deadline per command | 5 min plus literal allowance (`COMMAND_TIMEOUT`) | `imap/conn.rs` |
| Minimum literal transfer rate | 32 KiB/s: a literal of n bytes gets the idle timeout + n / rate, added to the command deadline (`MIN_LITERAL_RATE`) | `imap/conn.rs` |
| `VANISHED` ranges kept per sync step (more: UID lists are compared) | 100 000 (`MAX_VANISHED_RANGES`) | `imap/session.rs` |
| Unsolicited flag updates kept per sync step | 100 000 (`MAX_UNSOLICITED_FLAG_UPDATES`) | `imap/session.rs` |
| UIDs per `UID SEARCH` | 5 000 000 (`MAX_SEARCH_RESULTS`) | `imap/session.rs` |
| Header-field bytes parsed per new message | 256 KiB (`MAX_HEADER_FIELDS_BYTES`) | `sync.rs` |
| `References` kept per message | first + last 50 (`MAX_REFERENCES`); `In-Reply-To`: 10 | `thread.rs` |

The connection is closed for further commands after a timeout or an oversized
response, because its position in the stream is unknown. A `FETCH` response for a
UID that was not requested only contributes its flags; a new message whose
`BODYSTRUCTURE` is nested too deeply is fetched again without it.

`MAX_NESTING` was measured by parsing nested `BODYSTRUCTURE`s on a 2 MiB thread:
release builds manage about 400 levels, debug builds about 40. The test
`tests::deeply_nested_responses_do_not_crash_the_engine` runs the check in a child
process, so a regression shows up as a failed test, not an aborted test run.

### Engine Tests

```sh
cargo test -p wemailit-core
```

Most tests run against `imap/fake.rs`, an in-process IMAP server on a local socket
with switchable CONDSTORE, QRESYNC, SPECIAL-USE, `AUTH=PLAIN`, implicit TLS and STARTTLS
(certificates generated with `rcgen`). They cover initial sync, incremental sync,
flag changes, expunges, UIDVALIDITY reset, servers without CONDSTORE, unsolicited
`EXPUNGE`, unparseable responses, threading, TLS verification, STARTTLS refusal, login
with literals, and that passwords stay out of the store and `Debug` output.

### Tests Against a Real IMAP Server

`live_tests.rs` runs only when these environment variables are set. It only reads
(sync, list, fetch with `BODY.PEEK` over `EXAMINE`); it never changes flags or deletes
mail. Use a throwaway test account.

| Variable | Meaning |
|---|---|
| `WEMAILIT_TEST_IMAP_HOST` | Server host name or IP |
| `WEMAILIT_TEST_IMAP_PORT` | Port |
| `WEMAILIT_TEST_IMAP_USER` | Login name |
| `WEMAILIT_TEST_IMAP_PASSWORD` | Password |
| `WEMAILIT_TEST_IMAP_SECURITY` | Optional: `tls` (default), `starttls`, or `plain` (test builds only) |
| `WEMAILIT_TEST_IMAP_CA_FILE` | Optional: PEM file trusted *instead of* the system trust store (test builds only) |
| `WEMAILIT_TEST_IMAP_VERBOSE` | Optional: `1` prints subjects, snippets and bodies of the first conversations |

```sh
WEMAILIT_TEST_IMAP_HOST=mail.example.org WEMAILIT_TEST_IMAP_PORT=993 \
WEMAILIT_TEST_IMAP_USER=test@example.org WEMAILIT_TEST_IMAP_PASSWORD=... \
cargo test -p wemailit-core live_ -- --nocapture
```

A certificate given with `WEMAILIT_TEST_IMAP_CA_FILE` must still match the host name.

### Local Test Mail Server

Without a Mailcow server, [GreenMail](https://greenmail-mail-test.github.io/greenmail/)
works as a local IMAP/SMTP server. It needs Java 17. Start it with a throwaway user (the
part before `:` is the login, the part after `@` the mail domain):

```sh
java -Dgreenmail.setup.test.imap -Dgreenmail.setup.test.smtp \
     -Dgreenmail.hostname=127.0.0.1 \
     -Dgreenmail.users=<login>:<password>@example.test \
     -jar greenmail-standalone-2.1.15.jar
```

This listens on IMAP 3143 and SMTP 3025 (plus a REST API on 8080). Other ports:
`-Dgreenmail.imap.port=…`, `-Dgreenmail.smtp.port=…`, `-Dgreenmail.api.port=…`.
Deliver test mail over SMTP, for example with curl:

```sh
curl --url smtp://127.0.0.1:3025 --mail-from sender@example.test \
     --mail-rcpt <login>@example.test -T message.eml
```

Then run the real-server tests with `WEMAILIT_TEST_IMAP_PORT=3143`,
`WEMAILIT_TEST_IMAP_SECURITY=plain` and the login and password above.

Notes:

- GreenMail has no CONDSTORE, QRESYNC or SPECIAL-USE, so it exercises the fallback
  paths, not the fast paths Mailcow (Dovecot) uses.
- Its IMAPS port (3993) uses a self-signed certificate without a host name, which the
  engine's verification rejects even with `WEMAILIT_TEST_IMAP_CA_FILE`. Use plain 3143.
- GreenMail omits the space before literals in `FETCH` responses
  (`BODY[TEXT]<0>{24}`); the engine tolerates this.

## API Contract

The OpenAPI document is generated from the server code with `utoipa` and committed as
`api/openapi.json`. After changing the API, regenerate it:

```sh
scripts/gen-openapi.sh
```

On Windows, run it from Git Bash. `cargo test` fails while the committed file is out of
date. The running server also serves it at `/api/v1/openapi.json`.

## Container Image

```sh
docker build -t wemailit-web .
docker run --rm -p 127.0.0.1:8080:8080 wemailit-web
```

The image is multi-stage: Node builds the UI, Rust builds the server, and a slim Debian
runtime runs it as a non-root user.
