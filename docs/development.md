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

### Design Tokens

All colours, spacing, type and radii live in `web/src/styles/tokens.css` as CSS custom
properties, with light and dark themes. Components use only `var(--…)` values.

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
excludes it from the other Rust jobs.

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
